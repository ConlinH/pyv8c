"""准备 V8 SDK 或生成 Chromium Blink 绑定。"""

import argparse
import os
from contextlib import nullcontext
from pathlib import Path

from . import chromium, depot, v8


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", choices=("v8", "chromium"))
    versions = parser.add_mutually_exclusive_group()
    versions.add_argument("--version", help=f"默认 V8 {v8.DEFAULT}，Chromium {chromium.DEFAULT}")
    versions.add_argument("--list", action="store_true", help="列出近期版本")
    versions.add_argument("--select", action="store_true", help="交互选择版本")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--check", action="store_true", help="只读验证已有产物，无需联网")
    modes.add_argument("--sync", action="store_true", help="构建前重新同步选定标签及依赖")
    modes.add_argument("--sync-only", action="store_true", help="仅同步源码、依赖和 hooks")
    parser.add_argument("--root", type=Path, help="包含 v8/ 或 src/ 的工作区")
    parser.add_argument("--out", type=Path, help="GN 输出目录，构建时须在源码的 out/ 下")
    parser.add_argument("--depot-tools", type=Path, help="复用或安装 depot_tools 的目录")
    parser.add_argument("--jobs", "-j", type=int, default=os.cpu_count() or 1)
    parser.add_argument(
        "--target",
        action="append",
        default=[],
        help="额外构建的 Chromium 目标，例如 chrome，可重复指定",
    )
    parser.add_argument("--windows-sdk", help="构建时临时指定 Windows SDK 版本")
    proxy = parser.add_mutually_exclusive_group()
    proxy.add_argument("--proxy")
    proxy.add_argument("--no-proxy", action="store_true")
    args = parser.parse_args()
    project = v8 if args.project == "v8" else chromium
    if args.jobs < 1:
        parser.error("--jobs must be positive")
    if args.check and (args.select or args.list):
        parser.error("--check requires a local version")
    if args.target:
        if project is not chromium or args.check or args.sync_only or args.list:
            parser.error("--target requires a Chromium build")
        if any(not name or name.startswith("-") for name in args.target):
            parser.error("expected a Ninja target")
    try:
        version = args.version or project.DEFAULT
        if not args.check:
            env = depot.network(args.proxy, args.no_proxy)
            if args.select or args.list:
                version = depot.select_version(project, env, args.select)
                if args.list:
                    return
        if not project.VERSION.fullmatch(version):
            parser.error(f"Invalid {args.project} version: {version}")
        cache = depot.REPO / "build" / project.CACHE
        root = (args.root or cache / "versions" / version).resolve()
        src = root / project.SOLUTION
        out = (args.out or project.output(src)).resolve()
        print(f"{args.project} {version} | {src}", flush=True)
        if not args.check:
            tools = (args.depot_tools or depot.REPO / "build/v8-sdk/depot_tools").resolve()
            depot.prepare(tools, env)
            if args.sync or args.sync_only or not (src / "DEPS").is_file():
                depot.sync(src, version, project.URL, tools, env, args.jobs)
            elif not (root / ".gclient_entries").is_file():
                raise ValueError(f"Missing gclient state in {root}. Retry with --sync.")
        project.verify_source(src, version)
        if args.sync_only:
            return
        if not args.check:
            sdk = nullcontext()
            if args.windows_sdk:
                if os.name != "nt":
                    parser.error("--windows-sdk requires Windows")
                from .windows import sdk_override

                sdk = sdk_override(src, env, args.windows_sdk)
            with sdk:
                project.build(src, out, tools, env, args.jobs, version, *args.target)
        project.check(src, out)
    except (OSError, RuntimeError, ValueError) as error:
        parser.exit(1, f"{args.project}: {error}\n")


if __name__ == "__main__":
    main()
