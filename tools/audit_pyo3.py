"""核对正式 wheel、跨版本 Python 验收和原生 SDK 产物；不运行测试。"""

import argparse
import hashlib
import json
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

from check_layout import cargo_graph, sources

ENGINE_LIB = (
    "pyv8c_engine.dll"
    if sys.platform == "win32"
    else "libpyv8c_engine.dylib"
    if sys.platform == "darwin"
    else "libpyv8c_engine.so"
)


def _find_extension(package_files) -> str:
    if sys.platform == "win32":
        if "_pyv8c.pyd" not in package_files:
            raise ValueError("Wheel is missing _pyv8c.pyd")
        return "_pyv8c.pyd"
    matches = sorted(
        name for name in package_files if name.startswith("_pyv8c") and name.endswith(".so")
    )
    if len(matches) != 1:
        raise ValueError(f"Expected one _pyv8c*.so extension in wheel, got {matches}")
    return matches[0]


def digest(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def read(path: Path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def wheel_manifest(path: Path):
    with zipfile.ZipFile(path) as wheel:
        members = [name for name in wheel.namelist() if not name.endswith("/")]
        if len(members) != len(set(members)):
            raise ValueError("Wheel contains duplicate files")
        if any(
            not name.startswith(("pyv8c/", "pyv8c-")) or ".." in Path(name).parts or "\\" in name
            for name in members
        ):
            raise ValueError("Unexpected wheel member path")
        binaries = {
            name for name in members if name.lower().endswith((".dll", ".pyd", ".dylib", ".so"))
        }
        package = {
            name.removeprefix("pyv8c/"): hashlib.sha256(wheel.read(name)).hexdigest()
            for name in members
            if name.startswith("pyv8c/")
        }
        extension = _find_extension(package)
        (metadata,) = [name for name in members if name.endswith(".dist-info/METADATA")]
        (tags,) = [name for name in members if name.endswith(".dist-info/WHEEL")]
        tag = path.stem.split("-", 2)[-1]
        if (
            not tag.startswith("cp311-abi3-")
            or f"Tag: {tag}" not in wheel.read(tags).decode().splitlines()
        ):
            raise ValueError("Expected cp311-abi3 platform wheel")
        if "Requires-Python: >=3.11" not in wheel.read(metadata).decode().splitlines():
            raise ValueError("Wheel Python requirement does not match ABI floor")
        expected = {f"pyv8c/{extension}", f"pyv8c/{ENGINE_LIB}"}
        if binaries != expected:
            raise ValueError(f"Unexpected wheel binaries: {sorted(binaries)}")
        required = {
            "__init__.py",
            "_pyv8c.pyi",
            "py.typed",
            extension,
            ENGINE_LIB,
            "idl/idl.zip",
            "envs/default.json",
            "tls_profiles.json",
            "icudtl.dat",
        }
        if not required <= package.keys():
            raise ValueError(f"Wheel is missing package files: {sorted(required - package.keys())}")
        return members, package


def verify_native(native_dir: Path, source_root: Path, staging):
    verification = read(native_dir / "verification.json")
    if verification.get("passed") is not True or verification.get("repeat", 0) < 1:
        raise ValueError("Native SDK verification did not pass")
    for item in verification.get("hashes", []):
        path = Path(item["Path"]).resolve(strict=True)
        if digest(path) != item["Hash"].lower():
            raise ValueError(f"Native artifact changed after verification: {path}")
    sdk = native_dir / "sdk"
    if (sdk / "feature.txt").read_text(encoding="ascii").strip() != "navigation":
        raise ValueError("Expected a navigation SDK")
    manifest = (sdk / "source.sha256").read_text(encoding="utf-8-sig")
    if not manifest.strip():
        raise ValueError("Native SDK source manifest is empty")
    seen = set()
    allowed_external = {
        (source_root.parent / name).resolve()
        for name in (
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            "CMakeLists.txt",
            "pyproject.toml",
            "tools/isolate_std.cmake",
            "envs/145.0.7632.162.json",
            "envs/154.0.8030.0.json",
            "idls/default.txt",
            "idls/145.0.7632.162.zip",
            "idls/154.0.8030.0.zip",
        )
    }
    for line in manifest.splitlines():
        expected, name = line.split(maxsplit=1)
        path = (source_root / name).resolve(strict=True)
        if path in seen:
            raise ValueError(f"Duplicate SDK source entry: {name}")
        seen.add(path)
        if not path.is_relative_to(source_root) and path not in allowed_external:
            raise ValueError(f"SDK source path escapes repository: {name}")
        if digest(path) != expected.lower():
            raise ValueError(f"SDK source no longer matches build: {name}")
    engine = sdk / ENGINE_LIB
    icu = sdk / "icudtl.dat"
    if digest(engine) != staging["inputs"][ENGINE_LIB]:
        raise ValueError("Wheel was built from a different engine library")
    if digest(icu) != staging["inputs"]["icudtl.dat"]:
        raise ValueError("Wheel was built from a different ICU data file")
    return verification, manifest


def verify_python(report_path: Path, staging, wheel: Path, package_hashes):
    result = read(report_path)
    sha = digest(wheel)
    if result.get("passed") is not True or result.get("sha256") != sha:
        raise ValueError("Installed wheel verification did not pass for this wheel")
    if staging.get("wheel") and Path(staging["wheel"]).resolve() != wheel:
        raise ValueError("Wheel path differs between staging and verification")
    if staging.get("sha256") != sha:
        raise ValueError("Wheel SHA-256 differs from staging record")
    recorded = staging.get("inputs")
    if recorded != package_hashes:
        raise ValueError("Wheel package members differ from the build input hashes")
    runs = result.get("runs", [])
    versions = {row.get("python") for row in runs}
    if not {"3.11", "3.15"} <= versions or len(versions) != len(runs):
        raise ValueError("Verify at least CPython 3.11 and 3.15 on the same wheel")
    if any(
        row.get("returncode") != 0
        or row.get("sha256") != sha
        or row.get("inputs") != package_hashes
        or not row.get("tests")
        for row in runs
    ):
        raise ValueError("A Python run has a failed test or different wheel")
    if any(run["tests"] != runs[0]["tests"] for run in runs):
        raise ValueError("The test sets differ between Python modes")
    if len({row.get("extension_sha256") for row in runs}) != 1:
        raise ValueError("Python modes loaded different extension binaries")
    return result


def verify_release(wheel: Path, runs: list, repo: Path) -> str:
    versions = {row["python"] for row in runs}
    if versions != {f"3.{minor}" for minor in range(11, 16)}:
        raise ValueError(f"Expected CPython 3.11–3.15, got {sorted(versions)}")
    platform_tag = {
        "win32": "win_amd64",
        "linux": "manylinux_2_35_x86_64",
        "darwin": "macosx_15_0_arm64",
    }[sys.platform]
    if not wheel.name.endswith(f"-cp311-abi3-{platform_tag}.whl"):
        raise ValueError(f"Expected {platform_tag}, got {wheel.name}")
    with zipfile.ZipFile(wheel) as archive:
        prefix = wheel.name.split("-cp311-")[0] + ".dist-info/licenses/"
        licenses = repo / "licenses"
        for path in [
            repo / "LICENSE",
            licenses / "THIRD_PARTY_NOTICES.md",
            *(licenses / "third_party_licenses").glob("*.txt"),
        ]:
            name = path.name if path.parent == repo else path.relative_to(licenses).as_posix()
            if archive.read(prefix + name) != path.read_bytes():
                raise ValueError(f"License mismatch: {name}")
        if sys.platform == "darwin":
            with tempfile.TemporaryDirectory() as tmp:
                for name in archive.namelist():
                    if name.endswith((".so", ".dylib")):
                        verify_macho(Path(archive.extract(name, tmp)))
    return platform_tag


def verify_macho(binary: Path) -> None:
    def inspect(*args):
        return subprocess.check_output([*args, binary], text=True).strip()

    if inspect("lipo", "-archs") != "arm64":
        raise ValueError(f"Expected arm64 binary: {binary.name}")
    versions = [
        line.split()[1]
        for line in inspect("otool", "-l").splitlines()
        if line.strip().startswith("minos ")
    ]
    if len(versions) != 1 or tuple(map(int, versions[0].split(".")[:2])) > (15, 0):
        raise ValueError(f"Incompatible macOS deployment target for {binary.name}: {versions}")
    subprocess.run(["codesign", "--verify", "--strict", binary], check=True)
    dependencies = inspect("otool", "-L").splitlines()[1:]
    for entry in dependencies:
        if not entry.strip().startswith(
            ("/usr/lib/", "/System/Library/", "@rpath/", "@loader_path/")
        ):
            raise ValueError(f"Nonportable library reference in {binary.name}: {entry}")
    if not any(line.strip().startswith(f"@rpath/{ENGINE_LIB} ") for line in dependencies):
        raise ValueError(f"Missing relocatable engine reference in {binary.name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--build",
        type=Path,
        required=True,
        help="Directory containing staging.json and Python verification",
    )
    parser.add_argument(
        "--native", type=Path, required=True, help="Directory produced by tools/verify.ps1"
    )
    parser.add_argument(
        "--release",
        action="store_true",
        help="Require all five CPython minors and the release platform tag",
    )
    args = parser.parse_args()
    repo = Path(__file__).resolve().parents[1]
    source_root = repo / "src"
    build = args.build.resolve()
    native_dir = args.native.resolve()
    staging = read(build / "staging.json")
    wheel = Path(staging["wheel"]).resolve(strict=True)
    members, package_hashes = wheel_manifest(wheel)
    if digest(wheel) != staging.get("sha256"):
        raise ValueError("Wheel changed after staging")
    native, manifest = verify_native(native_dir, source_root, staging)
    python = verify_python(build / "python-verification.json", staging, wheel, package_hashes)
    default_version = (repo / "idls/default.txt").read_text(encoding="ascii").strip()
    default_files = {
        "idl/idl.zip": repo / "idls" / f"{default_version}.zip",
        "envs/default.json": repo / "envs" / f"{default_version}.json",
        "tls_profiles.json": source_root / "pyv8c" / "tls_profiles.json",
    }
    for member, path in default_files.items():
        if digest(path) != package_hashes[member]:
            raise ValueError(f"Wheel resource differs from current source: {member}")
    for path in (source_root / "pyv8c").rglob("*.py"):
        if "ctypes" in path.read_text(encoding="utf-8"):
            raise ValueError(f"Python source contains native ctypes forwarding: {path}")
    checked_files = sources()
    crate_graph = cargo_graph()
    result = {
        "schema": 3,
        "passed": True,
        "checks": [
            "navigation SDK feature and source manifest",
            f"native SDK verification repeated {native['repeat']} time(s)",
            f"wheel SHA-256 {staging['sha256']}",
            "installed wheel members match staging hashes",
            "standard CPython: " + ", ".join(row["python"] for row in python["runs"]),
            f"{len(python['runs'][0]['tests'])} pytest cases passed in each version",
            "all Python versions loaded the same extension binary",
            "wheel engine library and ICU data match the native SDK",
            "default IDL and environment match packaged resources",
            f"validated {len(members)} wheel files",
            f"validated {len(manifest.splitlines())} SDK source entries",
            f"Rust source-layout audit checked {checked_files} files",
            f"Rust dependency audit checked {len(crate_graph)} crate graphs",
        ],
    }
    if args.release:
        tag = verify_release(wheel, python["runs"], repo)
        result["checks"].append(f"CPython 3.11–3.15, {tag} and bundled license files verified")
    output = build / "pyo3-audit.json"
    output.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(result, ensure_ascii=False))


if __name__ == "__main__":
    main()
