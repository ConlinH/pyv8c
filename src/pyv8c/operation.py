"""Wait for a Rust operation without parking one Python worker per waiter."""

import asyncio
import weakref
from collections.abc import Callable
from typing import Generic, TypeVar

from . import _pyv8c

T = TypeVar("T")


class OperationHandle(Generic[T]):
    def __init__(
        self, owner: object, operation: _pyv8c.Pending, convert: Callable[..., T] | None = None
    ):
        # A temporary page may be the only reference to its browser and profile.
        self._owner = owner
        self._operation = operation
        self._convert = convert

    def cancel(self) -> None:
        self._operation.cancel()

    def result(self, timeout: float | None = None) -> T:
        value = self._operation.result(timeout)
        return self._convert(*value) if self._convert is not None else value

    async def wait(self) -> T:
        _pyv8c.guard()
        done: asyncio.Future[None] = asyncio.get_running_loop().create_future()
        # A cancelled waiter must not pin its event loop until the operation
        # finishes. Another waiter can still observe the same result.
        ref = weakref.ref(done)

        def deliver(waiter):
            if not waiter.done():
                waiter.set_result(None)

        def notify():
            waiter = ref()
            if waiter is None:
                return
            loop = waiter.get_loop()
            try:
                loop.call_soon_threadsafe(deliver, waiter)
            except RuntimeError:
                if not loop.is_closed():
                    raise

        self._operation.subscribe(notify)
        await done
        return self.result(timeout=0)

    async def _owned_wait(self) -> T:
        try:
            return await self.wait()
        except asyncio.CancelledError:
            self.cancel()
            raise
