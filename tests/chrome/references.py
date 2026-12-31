"""Local Chrome observations only. Never store wheel results as expectations."""

import hashlib
import json
import locale
import os
import platform
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class Scenario:
    mode: str = "http"
    cache: bool = False


SCENARIOS = {
    "prototypes": Scenario("cdp", cache=True),
    "integration": Scenario("cdp"),
    "navigation": Scenario(),
    "history": Scenario(),
    "content": Scenario(),
    "modules": Scenario(),
    "network": Scenario(),
    "events": Scenario("foreground"),
    "input_rejection": Scenario(),
    "observers": Scenario("foreground"),
    "dom": Scenario("foreground"),
    "forms": Scenario(cache=True),
    "performance": Scenario(),
    "form_data": Scenario(cache=True),
    "messaging": Scenario(),
    "websocket": Scenario(),
    "module_worker": Scenario(),
    "event_source": Scenario(),
    "crypto": Scenario(),
    "streams": Scenario(),
    "dom_traversal_media": Scenario(),
    "rendering": Scenario(),
    "shadow_dom": Scenario(cache=True),
    "storage": Scenario("restart"),
    "storage_restore": Scenario("restart"),
}

HERE = Path(__file__).parent


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def fingerprint(path):
    # Avoid scanning a 300 MiB chrome.dll on every edit.
    stat = path.stat()
    return [stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns, stat.st_ctime_ns]


def checksum(data):
    return hashlib.sha256(json.dumps(data, separators=(",", ":")).encode()).hexdigest()


class References:
    def __init__(self, args):
        self.folder = args.cache_dir / args.version
        self.common = {
            "schema": 1,
            "version": args.version,
            "executable": str(args.chrome),
            "chrome": digest(args.chrome) if sys.platform == "win32" else fingerprint(args.chrome),
            "runtime": {
                name: fingerprint(args.chrome.with_name(name))
                for name in ("chrome.dll", "chrome_elf.dll", "icudtl.dat", "resources.pak")
                if args.chrome.with_name(name).is_file()
            },
            "idl": digest(args.idl),
            "environment": digest(args.environment) if args.environment else None,
            "platform": platform.platform(),
            "locale": locale.setlocale(locale.LC_CTYPE),
            "timezone": list(time.tzname),
            # Small, local fixture package. Hash it once, including indirect
            # imports, instead of maintaining a second dependency graph.
            "inputs": {
                p.relative_to(HERE).as_posix(): digest(p) for p in sorted(HERE.rglob("*.py"))
            },
        }

    def key(self, name):
        return {**self.common, "case": name}

    def read(self, name):
        try:
            data = json.loads((self.folder / f"{name}.json").read_bytes())
            if not isinstance(data, dict) or data.get("key") != self.key(name):
                return None
            result = data["reference"]
            if not isinstance(result, dict) or not isinstance(result.get("value"), dict):
                return None
            ports = result["ports"]
            if not isinstance(ports, list) or not all(
                type(x) is int and 1024 <= x <= 65535 for x in ports
            ):
                return None
            return result if checksum(result) == data["sha256"] else None
        except (OSError, KeyError, ValueError):
            return None

    def write(self, name, reference):
        data = {"key": self.key(name), "reference": reference, "sha256": checksum(reference)}
        self.folder.mkdir(parents=True, exist_ok=True)
        stream = tempfile.NamedTemporaryFile(dir=self.folder, delete=False)
        tmp = Path(stream.name)
        try:
            with stream:
                stream.write(json.dumps(data, separators=(",", ":")).encode())
            os.replace(tmp, self.folder / f"{name}.json")
        finally:
            tmp.unlink(missing_ok=True)
