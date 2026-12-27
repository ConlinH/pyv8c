"""Populate the Cargo cache without fetching BoringSSL's full history."""

import os
import platform
import subprocess
import sys
import tempfile
from pathlib import Path

# Gitlink in btls-sys/deps/boringssl. Cargo still checks the pinned gitlink.
BORINGSSL = "https://github.com/google/boringssl.git"
REVISION = "427ec40cc8edc545253289232e885708c409e5ea"


def _default_target() -> str:
    if sys.platform == "win32":
        return "x86_64-pc-windows-msvc"
    if sys.platform == "darwin":
        return (
            "aarch64-apple-darwin"
            if platform.machine().lower() in {"arm64", "aarch64"}
            else "x86_64-apple-darwin"
        )
    output = subprocess.check_output(["rustc", "-vV"], text=True)
    for line in output.splitlines():
        if line.startswith("host: "):
            return line.removeprefix("host: ").strip()
    raise RuntimeError("Could not determine Rust host target")


TARGET = _default_target()


def main():
    fetch = ["cargo", "fetch", "--locked"]
    if not subprocess.run([*fetch, "--offline"], stderr=subprocess.PIPE).returncode:
        return
    # Keep the redirect scoped to Cargo and its git children. The lockfile always
    # names upstream, and each checkout gets its own writable build directory.
    with tempfile.TemporaryDirectory(prefix="pyv8c-bssl-") as tmp:
        mirror = Path(tmp).resolve()
        subprocess.run(["git", "init", "--quiet", "--bare", mirror], check=True)
        command = [
            "git",
            "-C",
            mirror,
            "-c",
            "http.version=HTTP/1.1",
            "-c",
            "fetch.fsckObjects=true",
            "-c",
            "http.lowSpeedLimit=1024",
            "-c",
            "http.lowSpeedTime=30",
            "fetch",
            "--depth=1",
            "--no-tags",
            "--no-recurse-submodules",
            BORINGSSL,
            f"{REVISION}:refs/heads/pinned",
        ]
        for attempt in range(3):
            if subprocess.run(command, check=attempt == 2).returncode == 0:
                break
        env = dict(os.environ, CARGO_NET_GIT_FETCH_WITH_CLI="true")
        count = int(env.get("GIT_CONFIG_COUNT", "0"))
        for key, value in [
            (f"url.{mirror.as_uri()}.insteadOf", BORINGSSL),
            ("core.autocrlf", "false"),
            ("http.version", "HTTP/1.1"),
        ]:
            env[f"GIT_CONFIG_KEY_{count}"] = key
            env[f"GIT_CONFIG_VALUE_{count}"] = value
            count += 1
        env["GIT_CONFIG_COUNT"] = str(count)
        subprocess.run(fetch, env=env, check=True)
    subprocess.run([*fetch, "--offline"], check=True)


if __name__ == "__main__":
    main()
