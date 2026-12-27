"""Execute one case in the interpreter containing the installed wheel."""

import json
import os
import sys
from importlib import import_module
from pathlib import Path


def run(case):
    # -I excludes cwd and PYTHONPATH. Import only the repository tests, never src/pyv8c.
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
    from tests.chrome import fixture

    if case == "prototypes":
        with fixture.browser() as browser:
            assert browser.idl_version == os.environ["PYV8C_CHROME_VERSION"]
            page = browser.new_profile().new_page()
            return json.loads(page.evaluate(sys.stdin.read()))
    if case == "integration":
        from tests.chrome.integration import host

        return host(**json.load(sys.stdin))
    if case == "storage_restore":
        from tests.chrome import storage

        return storage.run(restore=True)
    return import_module(f"tests.chrome.{case}").run()


if __name__ == "__main__":
    print(json.dumps(run(sys.argv[1])))
