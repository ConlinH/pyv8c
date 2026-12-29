"""Run from the repo root. Use --scale for the current wheel at 1–64 pages."""

import argparse
import asyncio
import hashlib
import json
import math
import statistics
import subprocess
import sys
import time
from collections import Counter
from contextlib import asynccontextmanager
from pathlib import Path

root = Path(__file__).resolve().parents[1]
idl = root / "idls/154.0.8030.0.zip"
clock = time.perf_counter
CHECK = "document.readyState+'|'+result+'|'+document.getElementById('check').textContent"


def visits(pages):
    return max(4, 64 // pages)


def parser(*, paired=False):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--output", type=Path)
    cli.add_argument(
        "--pages", type=int, nargs=None if paired else "+", default=32 if paired else None
    )
    cli.add_argument("--profiles", type=int, default=4)
    cli.add_argument("--rounds", type=int, default=5)
    cli.add_argument(
        "--python", type=Path, default=root / "build/runtime-ninja/verify-315/Scripts/python.exe"
    )
    cli.add_argument(
        "--baseline",
        type=Path,
        default=root
        / (
            "build/visit315/Scripts/python.exe"
            if paired
            else "build/verification/verify-visit315/Scripts/python.exe"
        ),
    )
    return cli


def process():
    try:
        import psutil
    except ImportError:
        # Only load the requested metrics dependency, never a second pyv8c.
        raise SystemExit(
            f"Install psutil in {sys.executable} before running this benchmark"
        ) from None
    return psutil.Process()


def check_result(value, key):
    if value != f"complete|{key + 500500}|{key}":
        raise ValueError(f"Invalid navigation result for {key}: {value!r}")


async def worker(port, *, options=None, observe=None, count=64, profiles=4, rounds=5):
    from pyv8c import _pyv8c
    from pyv8c.async_api import Browser

    proc = process()

    def mem():
        return proc.memory_info().private / 1048576

    def resources():
        return dict(handles=proc.num_handles(), threads=proc.num_threads(), private_mib=mem())

    nrounds = rounds
    per_page = visits(count)
    batch_size = count * per_page
    data = dict(
        pages=count,
        initial=resources(),
        version=sys.version,
        extension=_pyv8c.__file__,
        sha=hashlib.sha256(Path(_pyv8c.__file__).read_bytes()).hexdigest(),
        before=mem(),
    )
    async with Browser(idl_path=str(idl), **(options or {})) as browser:
        profiles = [await browser.new_profile() for _ in range(profiles)]
        start = clock()
        pages = [await profiles[i % len(profiles)].new_page() for i in range(count)]
        data["create"] = (clock() - start) * 1000 / count

        async def loop(i, p, offset, n):
            times = []
            for j in range(offset, offset + n):
                key = i * (2 + nrounds * per_page) + j
                start = clock()
                await p.goto(f"http://127.0.0.1:{port}/{key}/page")
                value = await p.evaluate(CHECK)
                check_result(value, key)
                times.append((clock() - start) * 1000)
            return times

        async def batch(offset, n):
            return sum(
                await asyncio.gather(*(loop(i, p, offset, n) for i, p in enumerate(pages))), []
            )

        await batch(0, 2)
        data["rounds"] = []
        for r in range(nrounds):
            start = clock()
            cpu = time.process_time()
            lat = await batch(2 + r * per_page, per_page)
            elapsed = clock() - start
            data["rounds"].append(
                dict(
                    rate=batch_size / elapsed,
                    cpu=(time.process_time() - cpu) * 1000 / batch_size,
                    p95=sorted(lat)[math.ceil(0.95 * batch_size) - 1],
                    memory=mem(),
                    lat=lat,
                    resources=resources(),
                )
            )
        if observe is not None:
            data.update(await observe(pages))
    data["closed"] = mem()
    data["on_close"] = resources()
    await asyncio.sleep(0.25)
    data["settled"] = resources()
    rounds = data["rounds"]
    data["rate"] = nrounds * batch_size / sum(batch_size / r["rate"] for r in rounds)
    data["cpu"] = statistics.mean(r["cpu"] for r in rounds)
    latencies = sorted(x for r in rounds for x in r["lat"])
    data["p95"] = latencies[math.ceil(0.95 * len(latencies)) - 1]
    data["memory"] = statistics.median(r["memory"] for r in rounds)
    print(json.dumps(data))


@asynccontextmanager
async def fixture(count=64, rounds=5):
    seen = Counter()

    async def serve(reader, writer):
        try:
            while line := await reader.readline():
                path = line.split()[1].decode()
                await reader.readuntil(b"\r\n\r\n")
                seen[path] += 1
                _, key, file = path.split("/")
                if file == "page":
                    body = f'<!doctype html><body><div id="check">{int(key)}</div><script src="a.js"></script><script defer src="b.js"></script></body>'.encode()
                    mime = b"text/html"
                else:
                    body = (
                        b'globalThis.result=Number(document.getElementById("check").textContent);'
                        if file == "a.js"
                        else b"for(let i=1;i<=1000;i++)result+=i;"
                    )
                    mime = b"text/javascript"
                writer.write(
                    b"HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nContent-Type: "
                    + mime
                    + b"\r\nContent-Length: "
                    + str(len(body)).encode()
                    + b"\r\n\r\n"
                    + body
                )
                await writer.drain()
        except ConnectionError:
            pass
        finally:
            writer.close()

    expected = Counter(
        f"/{i}/{name}"
        for i in range(count * (2 + rounds * visits(count)))
        for name in ("page", "a.js", "b.js")
    )
    async with await asyncio.start_server(serve, "127.0.0.1", 0, backlog=256) as server:

        async def run(abi, exe, script, *args):
            seen.clear()
            proc = await asyncio.create_subprocess_exec(
                str(exe),
                "-I",
                script,
                str(server.sockets[0].getsockname()[1]),
                *args,
                stdout=subprocess.PIPE,
            )
            try:
                raw, _ = await asyncio.wait_for(proc.communicate(), 180)
            except TimeoutError:
                subprocess.run(["taskkill", "/PID", str(proc.pid), "/T", "/F"], check=True)
                raise
            if proc.returncode != 0:
                raise RuntimeError(f"{exe} exited with status {proc.returncode}")
            if seen != expected:
                raise RuntimeError(
                    f"Wrong requests: missing={(expected - seen).most_common(3)}, extra={(seen - expected).most_common(3)}"
                )
            row = json.loads(raw)
            if not row["version"].startswith("3.15."):
                raise RuntimeError(f"{exe} has unexpected version for Python {abi}")
            row.update(requests=seen.total(), abi=abi)
            return row

        yield run


async def scale(args):
    directory = args.output or root / "build/runtime-ninja/nav-scale"
    directory.mkdir(parents=True, exist_ok=True)
    for count in args.pages or (1, 4, 8, 16, 32, 64):
        async with fixture(count, args.rounds) as run:
            for index in range(2):
                row = await run(
                    "315", args.python, __file__, str(count), str(args.profiles), str(args.rounds)
                )
                (directory / f"{count}-315-{index}.json").write_bytes(json.dumps(row).encode())
                print(count, "315", round(row["rate"], 2), row["requests"], flush=True)


async def main(args):
    out = args.output or root / "build/runtime-ninja/nav64"
    count = (args.pages or [64])[0]
    out.mkdir(parents=True, exist_ok=True)
    samples = {}
    async with fixture(count, args.rounds) as run:
        abi = "315"
        for idx, kind in enumerate(("old", "new", "new", "old")):
            exe = args.baseline if kind == "old" else args.python
            row = await run(abi, exe, __file__, str(count), str(args.profiles), str(args.rounds))
            samples.setdefault(abi + kind, []).append(row)
            row["kind"] = kind
            (out / f"{abi}-{idx}-{kind}.json").write_bytes(json.dumps(row).encode())
            print(
                abi,
                kind,
                [round(row[k], 2) for k in ("create", "rate", "cpu", "p95", "memory", "closed")],
                flush=True,
            )

    summary = {
        key: {
            metric: round(statistics.mean(row[metric] for row in rows), 2)
            for metric in ("create", "rate", "cpu", "p95", "memory", "closed")
        }
        for key, rows in samples.items()
    }
    (out / "summary.json").write_text(json.dumps(summary, indent=2))


if __name__ == "__main__":
    if len(sys.argv) == 5 and sys.argv[1].isdigit():
        asyncio.run(
            worker(
                sys.argv[1],
                count=int(sys.argv[2]),
                profiles=int(sys.argv[3]),
                rounds=int(sys.argv[4]),
            )
        )
    else:
        cli = parser()
        cli.add_argument("--scale", action="store_true")
        args = cli.parse_args()
        if min(args.profiles, args.rounds, *(args.pages or [64])) < 1 or (
            not args.scale and len(args.pages or []) > 1
        ):
            cli.error("Use positive counts; multiple page counts require --scale")
        asyncio.run(scale(args) if args.scale else main(args))
