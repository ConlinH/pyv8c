import asyncio
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'pyv8c'))

from pyv8c.async_api import Browser


async def main():
    async with Browser(real_network=False) as browser:
        page = browser.new_page()
        await page.set_content('<title>pyv8c OK</title>')
        title = page.evaluate('document.title')
        assert title == 'pyv8c OK'
    print(f'{title} | Python {sys.version.split()[0]} | GIL={sys._is_gil_enabled()}')


if __name__ == '__main__':
    asyncio.run(main())
