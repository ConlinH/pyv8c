"""Async wrappers. Closing must be possible even when every caller is waiting on JS."""

from __future__ import annotations

import asyncio
import json
import threading
from asyncio import run
from concurrent.futures import Future, ThreadPoolExecutor
from functools import partial
from os import PathLike
from typing import Any, Coroutine, Generic, Self, TypeVar, Unpack

from . import _pyv8c, sync_api
from .logging import (
    LogBackpressureError,
    LogConfig,
    LogError,
    LogReceipt,
    LogStats,
    _deadline,
    _Logger,
    _Record,
    _Source,
)
from .logging import (
    Logs as _Logs,
)
from .network import (
    CipherSuites,
    Cookie,
    Cookies,
    FetchOptions,
    Hook,
    Request,
    RequestOptions,
    Response,
    TLSOptions,
    Transport,
    TransportCapabilities,
    TransportInput,
)
from .overrides import Overrides as _Overrides
from .trace import TraceConfig, TraceReader, TraceReport

__all__ = [
    "Browser",
    "Profile",
    "Page",
    "Mouse",
    "run",
    "Cookie",
    "Cookies",
    "FetchOptions",
    "Request",
    "Response",
    "Transport",
    "TLSOptions",
    "CipherSuites",
    "TraceConfig",
    "TraceReader",
    "TraceReport",
    "LogConfig",
    "LogReceipt",
    "LogStats",
    "LogError",
    "LogBackpressureError",
    "Logs",
]

# Never schedule a close behind the default executor's jobs. Submitting before
# returning the awaitable also makes cancellation of its first waiter harmless.
_closers = ThreadPoolExecutor(max_workers=4, thread_name_prefix="pyv8c-close")
_log_workers = ThreadPoolExecutor(max_workers=4, thread_name_prefix="pyv8c-log")


async def _wait_closed(future):
    await asyncio.shield(asyncio.wrap_future(future))


async def _wait_log(future):
    try:
        return await asyncio.shield(future)
    except asyncio.CancelledError:

        def consume(done):
            if not done.cancelled():
                done.exception()

        future.add_done_callback(consume)
        raise


class Logs(_Logger[Coroutine[Any, Any, LogReceipt]]):
    """Asynchronous façade for the Browser's shared publication writer."""

    def __init__(self, logs: _Logs):
        self._logs = logs
        self._opening = logs._opening

    async def _ready(self) -> None:
        """Await writer handshake without blocking the event-loop thread."""
        self._publisher = await _wait_log(asyncio.wrap_future(self._opening))

    async def _write(self, record: _Record, source: _Source, end: float) -> LogReceipt:
        future = asyncio.get_running_loop().run_in_executor(
            _log_workers,
            partial(self._logs._write, record, source, end),
        )
        return await _wait_log(future)

    async def flush(self, *, timeout: float = 30) -> int:
        _pyv8c.guard()
        end = _deadline(timeout)
        future = asyncio.get_running_loop().run_in_executor(
            _log_workers, partial(self._logs._flush, end)
        )
        return await _wait_log(future)

    async def stats(self) -> LogStats:
        _pyv8c.guard()
        future = asyncio.get_running_loop().run_in_executor(_log_workers, self._logs.stats)
        return await _wait_log(future)


T = TypeVar("T", bound=sync_api.Browser | sync_api.Profile | sync_api.Page)


class _Closable(Generic[T]):
    def __init__(self, native: T):
        self._native = native
        self._lock = threading.Lock()
        self._closing: Future[None] | None = None

    @property
    def closed(self) -> bool:
        return self._native.closed

    def close(self) -> Coroutine[Any, Any, None]:
        _pyv8c.guard()
        with self._lock:
            if self._closing is None or (
                self._closing.done() and self._closing.exception() is not None
            ):
                self._closing = _closers.submit(self._native.close)
            return _wait_closed(self._closing)

    async def __aenter__(self) -> Self:
        return self

    async def __aexit__(self, exc_type, exc, tb) -> bool:
        try:
            await self.close()
        except BaseException as close_error:
            if exc is None:
                raise
            exc.add_note(f"close failed: {close_error}")
        return False


async def _create(factory, **kwargs):
    _pyv8c.guard()
    work = asyncio.get_running_loop().run_in_executor(None, partial(factory, **kwargs))
    try:
        return await asyncio.shield(work)
    except asyncio.CancelledError:

        def release(done):
            if not done.cancelled() and done.exception() is None:
                _closers.submit(done.result().close)

        work.add_done_callback(release)
        raise


class Browser(_Closable[sync_api.Browser]):
    def __init__(
        self,
        *,
        idl_path: str | PathLike[str] | None = None,
        tls_profiles_path: str | PathLike[str] | None = None,
        environment: sync_api.Input = None,
        transport: TransportInput = None,
        trace: bool | TraceConfig = False,
        log: LogConfig | None = None,
    ):
        super().__init__(
            sync_api.Browser(
                idl_path=idl_path,
                tls_profiles_path=tls_profiles_path,
                environment=environment,
                transport=transport,
                trace=trace,
                log=log,
                _log_executor=_log_workers,
            )
        )
        self._logs = None if self._native.logs is None else Logs(self._native.logs)
        self._default: Profile | None = None

    @property
    def logs(self) -> Logs | None:
        if self._native.logs is not None and (
            self._logs is None or self._logs._logs is not self._native.logs
        ):
            self._logs = Logs(self._native.logs)
        return self._logs

    async def __aenter__(self) -> Self:
        if self.logs is not None:
            await self.logs._ready()
        return self

    @property
    def idl_version(self) -> str:
        return self._native.idl_version

    @property
    def transport_capabilities(self) -> TransportCapabilities | None:
        return self._native.transport_capabilities

    @property
    def environment(self) -> sync_api.Environment:
        return self._native.environment

    @property
    def transport(self) -> Transport | None:
        return self._native.transport

    async def new_profile(
        self,
        *,
        environment: sync_api.Input = None,
        transport: TransportInput = None,
        loader: Hook | None = None,
        interceptor: Hook | None = None,
        trace: bool | TraceConfig | None = None,
        user_data_dir: str | PathLike[str] | None = None,
        persist_session_cookies: bool = False,
    ) -> Profile:
        profile = await _create(
            self._native.new_profile,
            environment=environment,
            transport=transport,
            loader=loader,
            interceptor=interceptor,
            trace=trace,
            user_data_dir=user_data_dir,
            persist_session_cookies=persist_session_cookies,
        )
        return Profile(self, profile)

    async def new_page(self, *, trace: bool | TraceConfig | None = None) -> Page:
        page = await _create(self._native.new_page, trace=trace)
        if self._default is None or self._default._native is not page.profile:
            self._default = Profile(self, page.profile)
        return Page(self._default, page)


class Profile(_Closable[sync_api.Profile]):
    def __init__(self, browser: Browser, profile: sync_api.Profile):
        super().__init__(profile)
        self.browser = browser

    @property
    def environment(self) -> sync_api.Environment:
        return self._native.environment

    @property
    def transport(self) -> Transport | None:
        return self._native.transport

    @property
    def overrides(self) -> _Overrides:
        return self._native.overrides

    async def unimplemented(self, *, reset: bool = False) -> dict[str, int]:
        """Collect per-page counts without blocking the event loop."""
        _pyv8c.guard()
        return await asyncio.to_thread(self._native.unimplemented, reset=reset)

    @property
    def cookies(self) -> Cookies:
        return self._native.cookies

    async def flush(self) -> None:
        _pyv8c.guard()
        await asyncio.to_thread(self._native.flush)

    async def new_page(self, *, trace: bool | TraceConfig | None = None) -> Page:
        return Page(self, await _create(self._native.new_page, trace=trace))


class Mouse:
    def __init__(self, mouse: sync_api.Mouse):
        self._native = mouse

    async def move(self, x: float, y: float, *, steps: int = 1, timeout: float = 30) -> None:
        _pyv8c.guard()
        await self._native._move(x, y, steps=steps, timeout=timeout)._owned_wait()

    async def down(
        self,
        *,
        button: sync_api.MouseButton = "left",
        click_count: int = 1,
        timeout: float = 30,
    ) -> None:
        _pyv8c.guard()
        await self._native._down(
            button=button, click_count=click_count, timeout=timeout
        )._owned_wait()

    async def up(
        self,
        *,
        button: sync_api.MouseButton = "left",
        click_count: int = 1,
        timeout: float = 30,
    ) -> None:
        _pyv8c.guard()
        await self._native._up(
            button=button, click_count=click_count, timeout=timeout
        )._owned_wait()

    async def click(
        self,
        x: float,
        y: float,
        *,
        button: sync_api.MouseButton = "left",
        click_count: int = 1,
        delay: float = 0,
        timeout: float = 30,
    ) -> None:
        _pyv8c.guard()
        await self._native._click(
            x, y, button=button, click_count=click_count, delay=delay, timeout=timeout
        )._owned_wait()

    async def wheel(self, delta_x: float, delta_y: float, *, timeout: float = 30) -> None:
        _pyv8c.guard()
        await self._native._wheel(delta_x, delta_y, timeout=timeout)._owned_wait()


class Keyboard:
    def __init__(self, keyboard: sync_api.Keyboard):
        self._native = keyboard

    async def down(self, key: str, *, timeout: float = 30) -> None:
        _pyv8c.guard()
        await self._native._down(key, timeout=timeout)._owned_wait()

    async def up(self, key: str, *, timeout: float = 30) -> None:
        _pyv8c.guard()
        await self._native._up(key, timeout=timeout)._owned_wait()

    async def press(self, key: str, *, delay: float = 0, timeout: float = 30) -> None:
        _pyv8c.guard()
        await self._native._press(key, delay=delay, timeout=timeout)._owned_wait()

    async def type(self, text: str, *, delay: float = 0, timeout: float = 30) -> None:
        _pyv8c.guard()
        await self._native._type(text, delay=delay, timeout=timeout)._owned_wait()

    async def insert_text(self, text: str, *, timeout: float = 30) -> None:
        _pyv8c.guard()
        await self._native._insert_text(text, timeout=timeout)._owned_wait()


class Page(_Closable[sync_api.Page]):
    def __init__(self, profile: Profile, page: sync_api.Page):
        super().__init__(page)
        self.profile = profile
        self._mouse = Mouse(page.mouse)
        self._keyboard = Keyboard(page.keyboard)

    @property
    def mouse(self) -> Mouse:
        return self._mouse

    @property
    def keyboard(self) -> Keyboard:
        return self._keyboard

    async def evaluate(
        self, source: str, timeout: float | None = 30, *, filename: str | None = None
    ) -> str:
        _pyv8c.guard()
        return await self._native.submit(source, timeout, filename=filename)._owned_wait()

    async def evaluate_json(
        self, source: str, timeout: float | None = 30, *, filename: str | None = None
    ) -> Any:
        _pyv8c.guard()
        text = await self._native._submit_json(source, timeout, filename=filename)._owned_wait()
        return json.loads(text)

    async def set_content(
        self,
        html: str,
        *,
        url: str = "about:blank",
        timeout: float = 30,
        wait_until: sync_api.LoadState = "load",
    ) -> None:
        _pyv8c.guard()
        await self._native._set_content(html, url, timeout, wait_until)._owned_wait()

    async def wait_for(self, expression: str, timeout: float = 30) -> None:
        _pyv8c.guard()
        await self._native._wait_for(expression, timeout)._owned_wait()

    async def wait_for_selector(self, selector: str, *, timeout: float = 30) -> None:
        _pyv8c.guard()
        await self._native._wait_for_selector(selector, timeout)._owned_wait()

    async def hover(self, selector: str, *, force: bool = False, timeout: float = 30) -> None:
        _pyv8c.guard()
        await self._native._hover(selector, force=force, timeout=timeout)._owned_wait()

    async def click(
        self,
        selector: str,
        *,
        button: sync_api.MouseButton = "left",
        click_count: int = 1,
        delay: float = 0,
        force: bool = False,
        timeout: float = 30,
    ) -> None:
        _pyv8c.guard()
        await self._native._click(
            selector,
            button=button,
            click_count=click_count,
            delay=delay,
            force=force,
            timeout=timeout,
        )._owned_wait()

    async def press(
        self,
        selector: str,
        key: str,
        *,
        delay: float = 0,
        force: bool = False,
        timeout: float = 30,
    ) -> None:
        _pyv8c.guard()
        await self._native._press(
            selector, key, delay=delay, force=force, timeout=timeout
        )._owned_wait()

    async def type(
        self,
        selector: str,
        text: str,
        *,
        delay: float = 0,
        force: bool = False,
        timeout: float = 30,
    ) -> None:
        _pyv8c.guard()
        await self._native._type(
            selector, text, delay=delay, force=force, timeout=timeout
        )._owned_wait()

    async def fill(
        self,
        selector: str,
        value: str,
        *,
        force: bool = False,
        timeout: float = 30,
    ) -> None:
        _pyv8c.guard()
        await self._native._fill(selector, value, force=force, timeout=timeout)._owned_wait()

    async def set_trace(self, enabled: bool) -> None:
        _pyv8c.guard()
        await asyncio.to_thread(self._native.set_trace, enabled)

    @property
    def url(self) -> str:
        return self._native.url

    @property
    def origin(self) -> str:
        return self._native.origin

    async def goto(
        self, url: str, timeout: float = 30, *, wait_until: sync_api.LoadState = "load"
    ) -> str:
        _pyv8c.guard()
        return await self._native._navigate(url, timeout, wait_until)._owned_wait()

    async def wait_for_load_state(
        self, state: sync_api.LoadState = "load", timeout: float = 30
    ) -> None:
        _pyv8c.guard()
        await self._native._wait_for_load_state(state, timeout)._owned_wait()

    async def request(self, url: str, **kwargs: Unpack[RequestOptions]) -> Response:
        _pyv8c.guard()
        return await self._native.submit_request(url, **kwargs)._owned_wait()

    async def fetch(self, url: str, **kwargs: Unpack[FetchOptions]) -> Response:
        _pyv8c.guard()
        return await self._native._fetch(url, **kwargs)._owned_wait()

    async def replace_document(self) -> int:
        _pyv8c.guard()
        return await asyncio.to_thread(self._native.replace_document)
