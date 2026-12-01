"""Reusable owner loop for Profile jobs of a single Browser."""
import asyncio
import json
import threading
from concurrent.futures import Future

from ..foundation.event_loop import create_event_loop
from .runtime import Runtime


class ProfileThread:
    def __init__(self):
        ready = Future()
        self.runtime = Runtime()
        self.jobs = set()
        self.thread = threading.Thread(target=self._serve, args=(ready,), name='pyv8c-profile')
        self.thread.start()
        self.loop = ready.result()

    def _serve(self, ready):
        async def serve():
            self.runtime.open()
            self.stop = asyncio.Event()
            ready.set_result(asyncio.get_running_loop())
            await self.stop.wait()

        try:
            with asyncio.Runner(loop_factory=create_event_loop) as runner:
                runner.run(serve())
        except BaseException as exc:
            if ready.done():
                raise
            ready.set_exception(exc)

    async def run(self, browser, callback, options):
        async def execute():
            job = asyncio.current_task()
            self.jobs.add(job)
            try:
                profile = browser._new_profile(self.runtime, **options)
                try:
                    profile._ensure_open()
                    return json.loads(json.dumps(await callback(profile), allow_nan=False))
                finally:
                    await profile.close()
            finally:
                self.jobs.discard(job)

        return await asyncio.wrap_future(asyncio.run_coroutine_threadsafe(execute(), self.loop))

    async def close(self, browser):
        async def drain():
            jobs = tuple(self.jobs)
            for job in jobs:
                if not job.cancelling():
                    job.cancel()
            await asyncio.gather(*jobs, return_exceptions=True)
            with browser._state_lock:
                profiles = [p for p in browser.profiles if p._runtime is self.runtime]
            for profile in profiles:
                await profile.close()
            await self.runtime.close()

        if self.thread.is_alive():
            await asyncio.wrap_future(asyncio.run_coroutine_threadsafe(drain(), self.loop))
            self.loop.call_soon_threadsafe(self.stop.set)
            await asyncio.to_thread(self.thread.join)
