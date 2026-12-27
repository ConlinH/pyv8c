"""Check the standalone Rust dependency graph and V8 binding boundary, offline."""

import argparse
import json
import re
import subprocess
from pathlib import Path

from fetch_rust import TARGET

ROOT = Path(__file__).resolve().parents[1] / "src"
REPO = ROOT.parent
# These crates are sufficient for the isolated binding target. Inspect the
# resolved graph, not the set of packages listed in the workspace lockfile.
EDGES = {
    "pyv8c-idl": set(),
    "pyv8c-web-macros": set(),
    "pyv8c-web": {"pyv8c-web-macros"},
    "pyv8c-bindings": {"pyv8c-web", "pyv8c-idl"},
}
HEAVY = {
    "html5ever",
    "scraper",
    "tokio",
    "wreq",
    "reqwest",
    "pyo3",
    "pyo3-ffi",
    "v8",
    "rusty_v8",
    "deno_core",
}


def check_transport(packages, nodes):
    # Validate the resolved production workspace, not the standalone network probe.
    expected = {"wreq", "btls", "btls-sys", "tokio-btls", "http2", "netty"}
    found = {}
    for node in nodes:
        package = packages[node["id"]]
        name = package["name"]
        if name in {"wreq-util", "reqwest", "hyper", "rustls", "native-tls", "openssl", "h2"}:
            raise ValueError(f"Unexpected transport dependency: {name}")
        if name not in expected:
            continue
        repo = "btls" if name in {"btls-sys", "tokio-btls"} else name
        source = package["source"] or ""
        prefix = f"git+https://github.com/0x676e67/{repo}?rev="
        if name in found or not re.fullmatch(re.escape(prefix) + r"([0-9a-f]{40})#\1", source):
            raise ValueError(f"Expected a single pinned {name}, got {source}")
        if name == "wreq" and set(node["features"]) != {
            "tokio-rt",
            "webpki-roots",
            "http2",
            "gzip",
        }:
            raise ValueError(f"Unexpected wreq features: {node['features']}")
        if name == "btls-sys" and node["features"]:
            raise ValueError("BoringSSL cache requires the standard btls-sys build")
        found[name] = source
    if missing := expected - found.keys():
        raise ValueError(f"Missing transport dependencies: {sorted(missing)}")
    if not found["btls"] == found["btls-sys"] == found["tokio-btls"]:
        raise ValueError("btls crates must use the same source revision")


def cargo_graph():
    # Cargo metadata needs platform filtering to work with a Windows-only
    # offline cache. Do not select all features or compile a build script.
    raw = subprocess.check_output(
        [
            "cargo",
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--offline",
            "--filter-platform",
            TARGET,
        ],
        cwd=REPO,
        timeout=90,
    )
    meta = json.loads(raw)
    if Path(meta["workspace_root"]).resolve() != REPO:
        raise ValueError("a different Cargo workspace captured this source tree")
    packages = {p["id"]: p for p in meta["packages"]}
    check_transport(packages, meta["resolve"]["nodes"])
    local = {}
    for key, package in packages.items():
        if package["source"] is not None:
            continue
        manifest = Path(package["manifest_path"]).resolve()
        if not manifest.is_relative_to(ROOT / "rust"):
            raise ValueError(f"external private crate: {manifest}")
        local[package["name"]] = key
    graph = {
        node["id"]: [
            dep["pkg"] for dep in node["deps"] if any(k["kind"] != "dev" for k in dep["dep_kinds"])
        ]
        for node in meta["resolve"]["nodes"]
    }
    result = {}
    for name, allowed in EDGES.items():
        key = local[name]
        if any("custom-build" in t["kind"] for t in packages[key]["targets"]):
            raise ValueError(f"{name} must not generate bindings through a build script")
        direct = {packages[dep]["name"] for dep in graph[key] if packages[dep]["source"] is None}
        if direct != allowed:
            raise ValueError(f"{name} depends on {direct}; expected {allowed}")
        seen, pending = set(), [key]
        while pending:
            current = pending.pop()
            if current not in seen:
                seen.add(current)
                pending.extend(graph[current])
        closure = sorted({packages[dep]["name"] for dep in seen})
        blocked = set(closure) & HEAVY
        if blocked:
            raise ValueError(f"{name} pulled in {sorted(blocked)}")
        result[name] = {"direct_local": sorted(direct), "resolved": closure}
    return result


def sources():
    # Focus on concrete cross-tree references, not source length or file names.
    legacy = re.compile(
        r"(?:\.\./)+(?:src|src_old|legacy|crates)/|\bv8_host_support\b|\bBindingOp\b|\bAdapterKind\b"
    )
    # Known Rust-only domains provide concrete canaries, not a proof of
    # ownership. A change introducing new adapter vocabulary still needs review.
    rust_only = re.compile(
        r"\b(?:DOMRect(?:ReadOnly|Init)?|DOMPoint(?:ReadOnly|Init)?|fromRect|fromPoint|"
        r"DataShape|PromiseStub|URLSearchParams|TextDecoder|TextEncoder|BlobPropertyBag|"
        r"FilePropertyBag|ImportNodeOptions|ElementCreationOptions|customElementRegistry|"
        r"XMLHttpRequest|AbortController|AbortSignal|ProgressEvent|Headers|RequestInit|ResponseInit|"
        r"onreadystatechange|encodeInto|ignoreBOM|selfOnly|attributeFilter|attributeOldValue|CustomOptions|EffectSpec)\b"
    )
    count = 0
    for folder in ("abi", "cpp", "rust", "cmake", "pyv8c"):
        for path in (ROOT / folder).rglob("*"):
            if path.suffix not in {".rs", ".cpp", ".h", ".cmake", ".toml", ".py"}:
                continue
            if not path.resolve().is_relative_to(ROOT):
                raise ValueError(f"source path escapes workspace: {path}")
            check_file(path, legacy)
            if folder in {"abi", "cpp"}:
                check_file(path, rust_only)
            count += 1
    check_file(ROOT / "CMakeLists.txt", legacy)
    return count + 1


def check_file(path, pattern):
    for line_no, line in enumerate(path.read_text(encoding="utf-8-sig").splitlines(), 1):
        match = pattern.search(line.replace(chr(92), "/"))
        if match:
            raise ValueError(
                f"{path.relative_to(ROOT)}:{line_no}: disallowed dependency {match[0]}"
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    result = {"checked_files": sources(), "standalone": cargo_graph()}
    if args.output:
        args.output.parent.mkdir(exist_ok=True, parents=True)
        args.output.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(f"Checked {result['checked_files']} files and {len(EDGES)} offline crate graphs")


if __name__ == "__main__":
    main()
