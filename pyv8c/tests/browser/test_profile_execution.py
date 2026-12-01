import asyncio
import threading
from concurrent.futures import Future

import pytest

from pyv8c.async_api import Browser


async def test_parallel_profiles_overlap_and_close_on_owners():
    barrier = threading.Barrier(2, timeout=5)

    async def job(profile):
        page = profile.new_page()
        barrier.wait()
        return [threading.get_ident(), page.evaluate('6 * 7')]

    async with Browser(real_network=False, execution_threads=2) as browser:
        left, right = await asyncio.gather(browser.run_profile(job), browser.run_profile(job))
        assert left[0] != right[0] and left[1] == right[1] == 42
        assert not browser.profiles
        threads = [lane.thread for lane in browser._profile_threads]
    assert all(not thread.is_alive() for thread in threads)


async def test_browser_close_cancels_waiting_profile_job():
    ready = Future()

    async def wait(profile):
        profile.new_page()
        ready.set_result(None)
        await asyncio.Event().wait()

    async with Browser(real_network=False, execution_threads=1) as browser:
        task = asyncio.create_task(browser.run_profile(wait))
        await asyncio.wrap_future(ready)
        await browser.close()
        with pytest.raises(asyncio.CancelledError):
            await task
        assert not browser.profiles
