"""Build the locked btls-sys libraries once for the current release target."""

import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from fetch_rust import REVISION, TARGET

if sys.platform == "win32":
    import msvcrt

    def _lock_file(stream) -> None:
        msvcrt.locking(stream.fileno(), msvcrt.LK_NBLCK, 1)

    LIB_NAMES = ("ssl.lib", "crypto.lib")
else:
    import fcntl

    def _lock_file(stream) -> None:
        fcntl.flock(stream.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)

    LIB_NAMES = ("libssl.a", "libcrypto.a")


def find_libclang_dir() -> str | None:
    if sys.platform == "win32":
        clang = shutil.which("clang")
        return str(Path(clang).parent) if clang else None
    if sys.platform == "darwin":
        candidates: list[Path] = []
        try:
            developer = subprocess.check_output(
                ["xcode-select", "-p"], text=True, stderr=subprocess.DEVNULL
            ).strip()
            candidates.append(Path(developer) / "Toolchains/XcodeDefault.xctoolchain/usr/lib")
        except (OSError, subprocess.CalledProcessError):
            pass
        candidates.append(Path("/Library/Developer/CommandLineTools/usr/lib"))
        for directory in candidates:
            if (directory / "libclang.dylib").is_file():
                return str(directory)
    return None


def configure_bindgen(env: dict[str, str]) -> None:
    if sys.platform != "linux" or env.get("BINDGEN_EXTRA_CLANG_ARGS"):
        return
    compiler = shutil.which("cc") or shutil.which("gcc")
    if compiler:
        include = subprocess.check_output([compiler, "-print-file-name=include"], text=True).strip()
        if Path(include).is_dir():
            env["BINDGEN_EXTRA_CLANG_ARGS"] = f"-I{include}"


def check_cache(dest: Path) -> Path:
    for name in (
        *(f"lib/{lib}" for lib in LIB_NAMES),
        "include/openssl/ssl.h",
        "include/openssl/x509v3.h",
    ):
        path = dest / name
        if not path.is_file() or not path.stat().st_size:
            raise RuntimeError(
                f"Incomplete BoringSSL cache, rebuild {dest}: missing or empty {name}"
            )
    return dest


def _find_built_lib(build_dir: Path, name: str) -> Path:
    direct = build_dir / name
    if direct.is_file():
        return direct
    subdir = "ssl" if "ssl" in name else "crypto"
    nested = build_dir / subdir / name
    if nested.is_file():
        return nested
    raise FileNotFoundError(f"Missing built BoringSSL library {name} in {build_dir}")


def prepare(target: Path) -> Path:
    # btls-sys copies the entire checkout, including non-buildable documents
    # that Windows may refuse to copy. Export the pinned gitlink separately;
    # leave patching, CMake options and compilation to the crate itself.
    cargo = ["cargo", "--locked", "--offline"]
    metadata = json.loads(
        subprocess.check_output(
            [*cargo, "metadata", "--format-version", "1", "--filter-platform", TARGET]
        )
    )
    (package,) = (p for p in metadata["packages"] if p["name"] == "btls-sys")
    crate = Path(package["manifest_path"]).parent
    git = ["git", "-C", crate]
    head = subprocess.check_output([*git, "rev-parse", "HEAD"], text=True).strip()
    link = subprocess.check_output([*git, "ls-tree", "HEAD", "deps/boringssl"], text=True)
    if not package["source"].endswith("#" + head) or link.split() != [
        "160000",
        "commit",
        REVISION,
        "deps/boringssl",
    ]:
        raise RuntimeError(
            "btls-sys or its BoringSSL gitlink does not match the locked build inputs"
        )
    flags = [
        os.getenv(k)
        for k in (
            "VCToolsVersion",
            "WindowsSDKVersion",
            "SDKROOT",
            "MACOSX_DEPLOYMENT_TARGET",
            "CARGO_ENCODED_RUSTFLAGS",
            "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS",
            "CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS",
            "CARGO_TARGET_X86_64_APPLE_DARWIN_RUSTFLAGS",
            "RUSTFLAGS",
            "CC",
            "CXX",
            "CFLAGS",
            "CXXFLAGS",
            "CL",
        )
    ]
    build_id = (
        TARGET,
        package["id"],
        REVISION,
        flags,
        hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
    )
    key = hashlib.sha256(json.dumps(build_id).encode()).hexdigest()[:16]
    dest = target.resolve() / "boringssl" / key
    for var in os.environ:
        if var.startswith(("BORING_BSSL_", "HOST_BORING_BSSL_", "TARGET_BORING_BSSL_")):
            if var != "BORING_BSSL_PATH" or Path(os.environ[var]).resolve() != dest:
                raise RuntimeError(f"Unset {var} before using the locked BoringSSL build")
    if dest.is_dir():
        return check_cache(dest)

    dest.parent.mkdir(parents=True, exist_ok=True)
    # The Cargo lock does not protect copying the libraries out of OUT_DIR.
    with (
        (dest.parent / "prepare.lock").open("a+b") as lock,
        tempfile.TemporaryDirectory(dir=dest.parent) as tmp,
    ):
        _lock_file(lock)
        if dest.is_dir():
            return check_cache(dest)
        work = Path(tmp)
        source = work / "source"
        source.mkdir()
        subprocess.run(
            ["git", "-C", crate / "deps/boringssl", "archive", "-o", work / "src.tar", REVISION],
            check=True,
        )
        subprocess.run(["tar", "-xf", work / "src.tar", "-C", source], check=True)
        env = dict(os.environ, BORING_BSSL_SOURCE_PATH=str(source), CMAKE_GENERATOR="Ninja")
        env.pop("BORING_BSSL_PATH", None)
        if not env.get("LIBCLANG_PATH"):
            libclang = find_libclang_dir()
            if libclang:
                env["LIBCLANG_PATH"] = libclang
        configure_bindgen(env)
        messages = subprocess.check_output(
            [
                *cargo,
                "build",
                "--release",
                "-p",
                "btls-sys",
                "--target-dir",
                target,
                "--message-format=json-render-diagnostics",
            ],
            env=env,
        )
        (out,) = (
            Path(m["out_dir"])
            for m in map(json.loads, messages.splitlines())
            if m["reason"] == "build-script-executed" and m["package_id"] == package["id"]
        )
        staged = work / "staged"
        (staged / "lib").mkdir(parents=True)
        for name in LIB_NAMES:
            shutil.copyfile(_find_built_lib(out / "build", name), staged / "lib" / name)
        shutil.copytree(source / "include", staged / "include")
        check_cache(staged).rename(dest)
    return dest


if __name__ == "__main__":
    print(prepare(Path(sys.argv[1])))
