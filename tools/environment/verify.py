"""Verify archived environments against matching IDL using the Rust resolver."""

import argparse
import json
import re
import zipfile
from pathlib import Path

from tools.idl._rust import run
from tools.idl.package import load

ROOT = Path(__file__).resolve().parents[2]


def verify(version):
    archive = ROOT / "idls" / f"{version}.zip"
    env = ROOT / "envs" / f"{version}.json"
    if not re.fullmatch(r"[0-9]+(?:\.[0-9]+){3}", version):
        raise ValueError("invalid archive version")
    manifest, _ = load(archive)
    if manifest["sources"]["chromium_version"] != version:
        raise ValueError(f"{archive}: mislabeled Chromium version")
    with zipfile.ZipFile(archive) as package:
        exposure = json.loads(package.read("exposure.json"))
    settings = json.loads(env.read_bytes())
    plan = run("coverage", archive, env)
    if f"Chrome/{version.split('.')[0]}." not in settings["navigator"]["user_agent"]:
        raise ValueError(f"{env}: wrong default user agent version")
    observations = run("inspect", archive, "--expand")
    expanded = {**exposure, "bindings": {**exposure["bindings"], "realms": observations}}
    if run("inspect", archive, "--compact", data=expanded) != exposure:
        raise ValueError(f"{archive}: exposure round trip mismatch")
    counts = {realm["name"]: len(realm["interfaces"]) for realm in observations}
    if set(counts) != {"Window", "DedicatedWorker"} or counts["Window"] != plan["interfaces"]:
        raise ValueError(f"{archive}: incomplete exposure")
    print(version, counts, plan["installed_members"], "Window properties")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", help="Check only this archived version")
    args = parser.parse_args()
    if args.version:
        verify(args.version)
        return
    versions = {p.stem for p in (ROOT / "envs").glob("*.json")}
    packages = {p.stem for p in (ROOT / "idls").glob("*.zip")}
    if packages != versions:
        raise ValueError(f"unpaired archives: {sorted(packages ^ versions)}")
    if (ROOT / "idls/default.txt").read_text(encoding="ascii").strip() not in versions:
        raise ValueError("missing default environment")
    for version in sorted(versions):
        verify(version)


if __name__ == "__main__":
    main()
