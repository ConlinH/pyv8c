"""Common depot_tools setup and tag-pinned checkouts."""

import os
import re
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
DEPOT_URL = "https://chromium.googlesource.com/chromium/tools/depot_tools.git"


def run(*args, cwd=None, env=None, capture=False, retries=0):
    for attempt in range(retries + 1):
        result = subprocess.run(
            args,
            cwd=cwd,
            env=env,
            capture_output=capture,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        if result.returncode == 0:
            return result.stdout
        if attempt < retries:
            time.sleep(2**attempt)
    detail = (result.stderr or "").strip()
    raise RuntimeError(f"{args[0]} failed ({result.returncode}) in {cwd or Path.cwd()}: {detail}")


def network(proxy, no_proxy):
    env = os.environ.copy()
    if no_proxy:
        for key in list(env):
            if key.upper() in ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"):
                del env[key]
        env["NO_PROXY"] = "*"
    if proxy or no_proxy:
        count = int(env.get("GIT_CONFIG_COUNT", "0"))
        for scheme in ("http", "https"):
            env[f"GIT_CONFIG_KEY_{count}"] = scheme + ".proxy"
            env[f"GIT_CONFIG_VALUE_{count}"] = proxy or ""
            count += 1
        env["GIT_CONFIG_COUNT"] = str(count)
    elif not any(env.get(k) for k in ("http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY")):
        # CIPD does not read Git's proxy settings.
        for key in ("https.proxy", "http.proxy"):
            proxy = subprocess.run(
                ["git", "config", "--get", key], capture_output=True, text=True
            ).stdout.strip()
            if proxy:
                break
    if proxy:
        env.update(HTTP_PROXY=proxy, HTTPS_PROXY=proxy, http_proxy=proxy, https_proxy=proxy)
    return env


def select_version(project, env, interactive):
    refs = run(
        "git", "ls-remote", "--tags", "--refs", project.URL, env=env, capture=True, retries=2
    )
    tags = {ref.split("\trefs/tags/", 1)[1] for ref in refs.splitlines() if "\trefs/tags/" in ref}
    versions = sorted(
        filter(project.VERSION.fullmatch, tags),
        key=lambda v: tuple(map(int, v.split("."))),
        reverse=True,
    )
    if not versions:
        raise RuntimeError("No matching release tags")
    choices = {}
    for tag in versions:
        choices.setdefault(tuple(tag.split(".")[: project.GROUP]), tag)
    latest = list(choices.values())[:12]
    for n, tag in enumerate(latest, 1):
        print(f"{n:2}. {tag}")
    if interactive:
        name = input("Select a number or exact tag [1]: ").strip() or "1"
        if name.isdecimal() and 1 <= int(name) <= len(latest):
            return latest[int(name) - 1]
        if name not in versions:
            raise ValueError(f"Unknown release tag: {name}")
        return name


def prepare(path, env):
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        run("git", "clone", "--depth=1", DEPOT_URL, path, env=env, retries=2)
    if not (path / "gclient.py").is_file():
        raise ValueError(f"Invalid depot_tools: {path}")
    env["PATH"] = str(path) + os.pathsep + env["PATH"]
    env["DEPOT_TOOLS_UPDATE"] = "0"
    if os.name == "nt":
        from .windows import configure

        configure(path, env)


def tool(path, name, *args):
    # Avoid the batch wrappers re-parsing GN quotes and arguments with spaces.
    if name == "gclient":
        python = path / (".cipd_bin/vpython3.exe" if os.name == "nt" else "vpython3")
    elif os.name == "nt":
        # Match depot_tools/python-bin/python3.bat without provisioning a vpython env.
        relative = (path / "python3_bin_reldir.txt").read_text("utf-8").strip()
        python = path / relative / "python3.exe"
    else:
        python = sys.executable
    return [str(python), str(path / f"{name}.py"), *args]


def sync(src, version, url, depot, env, jobs):
    root = src.parent
    root.mkdir(parents=True, exist_ok=True)
    config = root / ".gclient"
    if config.exists():
        content = config.read_text("utf-8")
        if (
            not re.search(rf"""['"]name['"]\s*:\s*['"]{src.name}['"]""", content)
            or url not in content
        ):
            raise ValueError(f"Unexpected solution in {config}")
    tag = f"refs/tags/{version}"
    if not (src / ".git").exists():
        if src.exists() and any(src.iterdir()):
            raise ValueError(f"Not an empty checkout: {src}")
        src.mkdir(exist_ok=True)
        run("git", "init", cwd=src, env=env)
        run("git", "remote", "add", "origin", url, cwd=src, env=env)
        run(
            "git",
            "config",
            "--replace-all",
            "remote.origin.fetch",
            f"+{tag}:{tag}",
            cwd=src,
            env=env,
        )

    def git(*args):
        return run("git", *args, cwd=src, env=env, capture=True).strip()

    if git("remote", "get-url", "origin").rstrip("/") != url:
        raise ValueError(f"Unexpected checkout origin: {src}")
    if git("status", "--porcelain"):
        raise ValueError(f"Refusing to switch a modified checkout: {src}")
    if not config.exists():
        solution = dict(name=src.name, url=url, deps_file="DEPS", managed=False, custom_deps={})
        config.write_text(f"solutions = [{solution!r}]\n", encoding="utf-8")
    if not git("tag", "--list", version):
        run("git", "fetch", "--depth=1", "origin", f"{tag}:{tag}", cwd=src, env=env, retries=2)
    run("git", "checkout", "--detach", tag, cwd=src, env=env)
    if os.name == "nt" and src.name == "src" and len(root.name) > 6:
        from hashlib import sha256

        from .windows import junction

        # Keep parallel versions independent, even in the same parent directory.
        root = junction(root.parent / ("c" + sha256(str(root).encode()).hexdigest()[:5]), root)
    run(
        *tool(
            depot, "gclient", "sync", "--no-history", "--revision", f"{src.name}@{tag}", f"-j{jobs}"
        ),
        cwd=root,
        env=env,
        retries=2,
    )
    if git("rev-parse", "HEAD") != git("rev-parse", f"{tag}^{{commit}}"):
        raise ValueError(f"gclient did not select {tag} in {src}")


def generate(src, out, depot, env, args, jobs, *targets):
    relative = out.relative_to(src)
    if not relative.parts or relative.parts[0] != "out" or len(relative.parts) < 2:
        raise ValueError(f"Choose a build directory inside {src / 'out'}")
    # Preserve a checkout's local GN overrides on incremental builds.
    options = [] if (out / "args.gn").is_file() else ["--args=" + " ".join(args)]
    run(*tool(depot, "gn", "gen", str(relative), *options), cwd=src, env=env)
    run(*tool(depot, "autoninja", "-C", str(relative), "-j", str(jobs), *targets), cwd=src, env=env)
