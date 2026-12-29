"""Compare current and legacy pyv8c on the same 32-page loopback workload."""

import asyncio
import csv
import hashlib
import json
import statistics
import sys
import time
from pathlib import Path

# The fixture starts isolated (-I) children. Import only the benchmark helpers here.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench_navigation as nav


async def measure(port, mode, site, pages_count, profiles, rounds_count):
    legacy = mode != "current"
    if legacy:
        sys.path.insert(0, str(site))
        from loguru import logger

        logger.remove()
        logger.add(sys.stderr, level="WARNING")
    import pyv8c
    from pyv8c.async_api import Browser

    if Path(pyv8c.__file__).resolve().is_relative_to(site) != legacy:
        raise RuntimeError(f"Unexpected package: {pyv8c.__file__}")
    process = nav.process()
    if legacy:
        files = [site / "pyv8c/pyv8/_pyv8.pyd", site / "pyv8c/_native/_native.pyd"]
        options = dict(
            idl_path=str(nav.root / "legacy/pyv8c/pyv8c/idl/idl.zip"),
            http_engine="curl_cffi",
            execution_threads=4 if mode == "legacy4" else 0,
        )
    else:
        files = [Path(pyv8c.__file__).parent / name for name in ("_pyv8c.pyd", "pyv8c_engine.dll")]
        options = dict(idl_path=str(nav.idl))
    hashes = {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in files}
    per_page = nav.visits(pages_count)
    host = asyncio.get_running_loop()
    barrier = asyncio.Barrier(profiles + 1)
    groups = [[] for _ in range(profiles)]

    async def sync():
        if asyncio.get_running_loop() is host:
            await barrier.wait()
        else:
            await asyncio.wrap_future(asyncio.run_coroutine_threadsafe(barrier.wait(), host))

    async def lane(profile, index):
        pages = [
            profile.new_page() if legacy else await profile.new_page()
            for _ in range(pages_count // profiles)
        ]

        async def visit(i, page, offset, count):
            samples = []
            for j in range(offset, offset + count):
                key = (i * profiles + index) * (2 + rounds_count * per_page) + j
                t = time.perf_counter()
                await page.goto(f"http://127.0.0.1:{port}/{key}/page")
                value = page.evaluate(nav.CHECK)
                if not legacy:
                    value = await value
                nav.check_result(value, key)
                samples.append((time.perf_counter() - t) * 1000)
            return samples

        async def batch(offset, count):
            return await asyncio.gather(*(visit(i, p, offset, count) for i, p in enumerate(pages)))

        await batch(0, 2)
        await sync()
        for r in range(rounds_count):
            await sync()
            groups[index] = await batch(2 + r * per_page, per_page)
            await sync()
        await sync()

    rounds = []

    async def collect():
        await barrier.wait()
        for _ in range(rounds_count):
            cpu = time.process_time()
            start = time.perf_counter()
            await barrier.wait()
            await barrier.wait()
            duration = time.perf_counter() - start
            used = time.process_time() - cpu
            lat = [ms for group in groups for page in group for ms in page]
            if len(lat) != pages_count * per_page:
                raise RuntimeError("Incomplete navigation batch")
            rounds.append(
                dict(
                    seconds=duration,
                    cpu_seconds=used,
                    private_mib=process.memory_info().private / 2**20,
                    lat=lat,
                )
            )
        await barrier.wait()

    async with Browser(**options) as browser:
        async with asyncio.TaskGroup() as tasks:
            for i in range(profiles):
                if legacy:
                    tasks.create_task(browser.run_profile(lambda p, i=i: lane(p, i)))
                else:
                    tasks.create_task(lane(await browser.new_profile(), i))
            tasks.create_task(collect())
    lat = sorted(ms for r in rounds for ms in r["lat"])
    print(
        json.dumps(
            dict(
                mode=mode,
                version=sys.version,
                sha=hashes,
                rounds=rounds,
                rate=len(lat) / sum(r["seconds"] for r in rounds),
                p95=lat[nav.math.ceil(len(lat) * 0.95) - 1],
                cpu=sum(r["cpu_seconds"] for r in rounds) * 1000 / len(lat),
                memory=statistics.median(r["private_mib"] for r in rounds),
            )
        )
    )


async def compare(args):
    directory = args.output or nav.root / "build/runtime-ninja/nav-paired"
    directory.mkdir(exist_ok=True, parents=True)
    modes = ("legacy0", "legacy4", "current")
    results = []
    async with nav.fixture(args.pages, args.rounds) as run:
        abi = "315"
        for pair, order in enumerate((modes, modes[::-1]), 1):
            for mode in order:
                exe = args.python if mode == "current" else args.baseline
                row = await run(
                    abi,
                    exe,
                    __file__,
                    mode,
                    str(args.site.resolve()),
                    str(args.pages),
                    str(args.profiles),
                    str(args.rounds),
                )
                (directory / f"{abi}-{mode}-{pair}.json").write_text(json.dumps(row))
                result = dict(
                    abi=abi,
                    mode=mode,
                    pair=pair,
                    requests=row["requests"],
                    **{key: round(row[key], 4) for key in ("rate", "p95", "cpu", "memory")},
                )
                results.append(result)
                print(result, flush=True)
    with (directory / "paired.csv").open("w", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=results[0].keys(), lineterminator="\n")
        writer.writeheader()
        writer.writerows(results)


if __name__ == "__main__":
    if len(sys.argv) == 7 and sys.argv[1].isdigit():
        asyncio.run(measure(sys.argv[1], sys.argv[2], Path(sys.argv[3]), *map(int, sys.argv[4:])))
    else:
        cli = nav.parser(paired=True)
        cli.add_argument("site", type=Path, help="Directory containing the legacy pyv8c package")
        args = cli.parse_args()
        if min(args.pages, args.profiles, args.rounds) < 1 or args.pages % args.profiles:
            cli.error("Use positive counts and a page count divisible by profiles")
        asyncio.run(compare(args))
