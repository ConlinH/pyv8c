"""Verify normal imports in both installed Python 3.15 environments."""

import argparse
import json
from pathlib import Path
import subprocess


PROBE = """
import asyncio, hashlib, json, sys, sysconfig
from pathlib import Path
from pyv8c.pyv8 import _pyv8
from pyv8c.async_api import Browser

async def visit():
    async with Browser() as browser:
        page = browser.new_profile().new_page()
        await page.set_content('<b>shared</b>')
        assert page.evaluate("document.querySelector('b').textContent") == 'shared'

asyncio.run(visit())
path = Path(_pyv8.__file__).resolve()
print(json.dumps([sys.version_info[:2], bool(sysconfig.get_config_var('Py_GIL_DISABLED')),
                  sys._is_gil_enabled(), str(path), hashlib.sha256(path.read_bytes()).hexdigest()]))
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ('regular', 'threaded', 'pyd'):
        parser.add_argument(arg, type=Path)
    args = parser.parse_args()
    target = args.pyd.resolve(strict=True)
    if target.name != '_pyv8.pyd':
        parser.error('expected _pyv8.pyd')
    hashes = set()
    for threaded, executable in [(False, args.regular), (True, args.threaded)]:
        output = subprocess.check_output([executable, '-I', '-X', 'faulthandler', '-c', PROBE],
                                         timeout=60, text=True)
        version, build, gil, path, digest = json.loads(output.splitlines()[-1])
        print(f'{executable}: {path}, SHA256={digest}, GIL={gil}', flush=True)
        if version != [3, 15] or build != threaded or gil == threaded or Path(path) != target:
            raise SystemExit('unexpected interpreter, GIL state or extension path')
        hashes.add(digest)
    if len(hashes) != 1:
        raise SystemExit('extension changed between runs')


if __name__ == '__main__':
    main()
