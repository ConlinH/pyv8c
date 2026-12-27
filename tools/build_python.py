"""Build the isolated dual-ABI wheel from the matching CMake SDK (offline)."""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

from boringssl import find_libclang_dir


def venv_python(venv: Path) -> Path:
    return venv / ("Scripts/python.exe" if sys.platform == "win32" else "bin/python")


if sys.platform == "win32":
    ENGINE_LIB = "pyv8c_engine.dll"
    ENGINE_LINK = "pyv8c_engine.lib"
    WRITER_NAME = "pyv8c-log-writer.exe"
    WHEEL_GLOB = "pyv8c-*-cp315-abi3.abi3t-win_amd64.whl"
elif sys.platform == "darwin":
    ENGINE_LIB = "libpyv8c_engine.dylib"
    ENGINE_LINK = "libpyv8c_engine.dylib"
    WRITER_NAME = "pyv8c-log-writer"
    WHEEL_GLOB = "pyv8c-*-cp315-abi3.abi3t-macosx_*.whl"
else:
    ENGINE_LIB = "libpyv8c_engine.so"
    ENGINE_LINK = "libpyv8c_engine.so"
    WRITER_NAME = "pyv8c-log-writer"
    WHEEL_GLOB = "pyv8c-*-cp315-abi3.abi3t-*.whl"


def _extension_member(packaged: list[str], expected_assets: dict[str, str]) -> str:
    extras = sorted(set(packaged) - set(expected_assets))
    if sys.platform == "win32":
        if extras != ["_pyv8c.pyd"] or len(packaged) != len(expected_assets) + 1:
            raise RuntimeError(f"Unexpected wheel contents: {packaged}")
        return "_pyv8c.pyd"
    if (
        len(extras) != 1
        or len(packaged) != len(expected_assets) + 1
        or not (extras[0].startswith("_pyv8c") and extras[0].endswith(".so"))
    ):
        raise RuntimeError(f"Unexpected wheel contents: {packaged}")
    return extras[0]


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sdk_sources(src: Path, sdk: Path, navigation: bool) -> str:
    expected_mode = "navigation" if navigation else "standalone"
    if (sdk / "feature.txt").read_text(encoding="ascii").strip() != expected_mode:
        raise RuntimeError(f"Expected a {expected_mode} SDK")
    manifest = (sdk / "source.sha256").read_bytes()
    if not manifest.strip():
        raise RuntimeError("Empty SDK source manifest")
    required = {
        "../Cargo.toml",
        "../Cargo.lock",
        "../rust-toolchain.toml",
        "../CMakeLists.txt",
        "../pyproject.toml",
        "../tools/isolate_std.cmake",
        "../envs/145.0.7632.162.json",
        "../envs/154.0.8030.0.json",
        "../idls/default.txt",
        "../idls/145.0.7632.162.zip",
        "../idls/154.0.8030.0.zip",
    }
    seen: set[Path] = set()
    for line in manifest.decode("utf-8-sig").splitlines():
        expected, name = line.split(maxsplit=1)
        path = (src / name).resolve(strict=True)
        if path in seen:
            raise RuntimeError(f"Duplicate path in SDK manifest: {name}")
        seen.add(path)
        if name in required and path == src.parent / name[3:]:
            required.remove(name)
        elif not path.is_relative_to(src) or path.relative_to(src).as_posix() != name:
            raise RuntimeError(f"Unexpected path in SDK manifest: {name}")
        if digest(path.read_bytes()) != expected.lower():
            raise RuntimeError(f"SDK source changed: {name}. Rebuild the CMake SDK first.")
    if required:
        raise RuntimeError(f"Incomplete SDK manifest: {sorted(required)}")
    return digest(manifest)


def verify(src: Path, build: Path, wheel: Path, python: Path, navigation: bool) -> str:
    version = subprocess.check_output(
        [
            str(python),
            "-I",
            "-c",
            'import sys,sysconfig;assert sys.version_info[:2]==(3,15);print("315t" if sysconfig.get_config_var("Py_GIL_DISABLED") else "315")',
        ],
        text=True,
    ).strip()
    venv = build / f"verify-{version}"
    interpreter = venv_python(venv)
    if not interpreter.exists():
        subprocess.run([str(python), "-I", "-m", "venv", "--without-pip", str(venv)], check=True)
    subprocess.run(
        [
            "uv",
            "pip",
            "install",
            "--offline",
            "--no-index",
            "--no-deps",
            "--reinstall",
            "--python",
            str(interpreter),
            str(wheel),
        ],
        env=dict(os.environ, UV_CACHE_DIR=str(build / "uv-cache")),
        check=True,
    )
    subprocess.run(
        [
            str(interpreter),
            "-I",
            "-X",
            "utf8",
            str(src / "tests/wheel.py"),
            version,
            "navigation" if navigation else "standalone",
        ],
        timeout=90,
        check=True,
    )
    return str(interpreter)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--sdk", type=Path, required=True)
    parser.add_argument("--build", type=Path, required=True)
    parser.add_argument("--python", type=Path, default=Path(sys.executable))
    parser.add_argument(
        "--standalone",
        dest="navigation",
        action="store_false",
        help="Build without navigation or network support",
    )
    parser.add_argument("--verify-python", action="append", type=Path, default=[])
    args = parser.parse_args()
    src = Path(__file__).resolve().parents[1] / "src"
    root = src.parent
    build, sdk = args.build.resolve(), args.sdk.resolve()
    version = (root / "idls/default.txt").read_text(encoding="ascii").strip()
    inputs = {
        "idl/idl.zip": root / "idls" / f"{version}.zip",
        "envs/default.json": root / "envs" / f"{version}.json",
        "tls_profiles.json": src / "pyv8c" / "tls_profiles.json",
        ENGINE_LIB: sdk / ENGINE_LIB,
        "icudtl.dat": sdk / "icudtl.dat",
    }
    if not (sdk / ENGINE_LINK).is_file():
        parser.error(f"Missing CMake SDK: {sdk}")
    source_hash = sdk_sources(src, sdk, args.navigation)
    hashes = {name: digest(path.read_bytes()) for name, path in inputs.items()}
    build.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=build, prefix="stage-") as temp:
        stage = Path(temp)
        package = stage / "src/pyv8c"
        package.mkdir(parents=True)
        for path in (src / "pyv8c").iterdir():
            if path.suffix in {".py", ".pyi"} or path.name == "py.typed":
                shutil.copy2(path, package)
                hashes[path.name] = digest(path.read_bytes())
        for name, path in inputs.items():
            (package / name).parent.mkdir(exist_ok=True)
            shutil.copy2(path, package / name)
        shutil.copy2(root / "LICENSE", stage)
        shutil.copy2(root / "licenses/THIRD_PARTY_NOTICES.md", stage)
        shutil.copytree(root / "licenses/third_party_licenses", stage / "third_party_licenses")
        project = (
            (root / "pyproject.toml")
            .read_text(encoding="utf-8")
            .replace('"src/rust/pyv8c/Cargo.toml"', f'"{src.as_posix()}/rust/pyv8c/Cargo.toml"')
        )
        (stage / "pyproject.toml").write_text(project, encoding="utf-8")
        python = str(args.python.resolve())
        env = dict(
            os.environ,
            PYV8C_RUNTIME_SDK=str(sdk),
            PYO3_PYTHON=python,
            CARGO_TARGET_DIR=str(build / "python-target"),
        )
        if sys.platform == "darwin":
            env.setdefault("MACOSX_DEPLOYMENT_TARGET", "13.0")
        features = ["--features", "navigation"] if args.navigation else []
        if args.navigation:
            if not env.get("LIBCLANG_PATH"):
                libclang = find_libclang_dir()
                if libclang:
                    env["LIBCLANG_PATH"] = libclang
            git = shutil.which("git")
            if sys.platform == "win32" and git and not shutil.which("perl"):
                env["PATH"] += os.pathsep + str(Path(git).parents[1] / "usr/bin")
            env["BORING_BSSL_PATH"] = subprocess.check_output(
                [sys.executable, root / "tools/boringssl.py", env["CARGO_TARGET_DIR"]],
                cwd=root,
                env=env,
                text=True,
            ).strip()
        logging_crate = root / "src/rust/logging/Cargo.toml"
        subprocess.run(
            [
                "cargo",
                "build",
                "--manifest-path",
                str(logging_crate),
                "--locked",
                "--offline",
                "--release",
                "--bin",
                "pyv8c-log-writer",
            ],
            env=env,
            cwd=root,
            check=True,
        )
        writer = Path(env["CARGO_TARGET_DIR"]) / "release" / WRITER_NAME
        if not writer.is_file():
            raise RuntimeError(f"Cargo did not produce the log writer: {writer}")
        shutil.copy2(writer, package / writer.name)
        hashes[writer.name] = digest(writer.read_bytes())
        subprocess.run(
            [
                "maturin",
                "build",
                "--locked",
                "--offline",
                "--release",
                "--interpreter",
                python,
                "--out",
                str(stage / "wheels"),
                *features,
            ],
            env=env,
            cwd=stage,
            check=True,
        )
        (wheel,) = (stage / "wheels").glob(WHEEL_GLOB)
        with zipfile.ZipFile(wheel) as archive:
            packaged = [
                name.removeprefix("pyv8c/")
                for name in archive.namelist()
                if name.startswith("pyv8c/") and not name.endswith("/")
            ]
            extension_name = _extension_member(packaged, hashes)
            for name, expected in hashes.items():
                if digest(archive.read(f"pyv8c/{name}")) != expected:
                    raise RuntimeError(f"Wheel input mismatch: {name}")
            hashes[extension_name] = digest(archive.read(f"pyv8c/{extension_name}"))
        if source_hash != sdk_sources(src, sdk, args.navigation):
            raise RuntimeError("SDK changed while building the wheel")
        output = build / "wheels" / wheel.name
        output.parent.mkdir(exist_ok=True)
        shutil.copy2(wheel, output)
    verified = [
        verify(src, build, output, exe.resolve(), args.navigation) for exe in args.verify_python
    ]
    (build / "staging.json").write_text(
        json.dumps(
            {
                "wheel": str(output),
                "sha256": digest(output.read_bytes()),
                "inputs": hashes,
                "sdk_source_sha256": source_hash,
                "navigation": args.navigation,
                "verified": verified,
            },
            indent=2,
        ),
        encoding="utf-8",
    )
    print(output)


if __name__ == "__main__":
    main()
