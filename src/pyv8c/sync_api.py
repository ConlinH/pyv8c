"""Synchronous Python façade for the minimal wheel."""

from __future__ import annotations

import json
import os
import threading
import weakref
from collections import Counter
from concurrent.futures import Executor
from contextlib import contextmanager
from enum import Enum, auto
from os import PathLike
from pathlib import Path
from typing import Any, Literal, Self, TypeAlias, Unpack

from . import _pyv8c
from .logging import LogBackpressureError, LogConfig, LogError, LogReceipt, Logs, LogStats
from .network import (
    CipherSuites,
    Cookie,
    Cookies,
    FetchOptions,
    HeaderInput,
    Hook,
    QueryParams,
    Request,
    RequestOptions,
    Response,
    TLSOptions,
    Transport,
    TransportCapabilities,
    TransportInput,
    _bind,
    _prepare_fetch_payload,
    _prepare_request_payload,
)
from .operation import OperationHandle
from .overrides import Overrides as _Overrides
from .trace import TraceConfig, TraceReader, TraceReport, _resolve, _toggle

__all__ = [
    "OperationHandle",
    "Browser",
    "Profile",
    "Page",
    "Mouse",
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
    "Logs",
    "LogError",
    "LogBackpressureError",
    "LogReceipt",
    "LogStats",
]
_browsers: weakref.WeakSet[Browser] = weakref.WeakSet()
_lock = threading.RLock()


def _closed(owner: str) -> _pyv8c.NativeError:
    error = _pyv8c.NativeError(f"{owner} is closed")
    error.status = 4
    return error


class _State(Enum):
    OPEN = auto()
    CLOSING = auto()
    CLOSED = auto()


def _attempt_all(actions):
    failure = None
    for action in actions:
        try:
            action()
        except BaseException as error:
            if failure is None:
                failure = error
            else:
                failure.add_note(f"Additional close failure: {error}")
    if failure is not None:
        raise failure


_closing_scope = threading.local()


@contextmanager
def _closing_tree(lock):
    # Browser -> Profile -> Page close on one thread. User destructors may
    # re-enter any ancestor, so release their roots outside the outermost lock.
    roots = getattr(_closing_scope, "roots", None)
    outer = roots is None
    if outer:
        _closing_scope.roots = roots = []
    try:
        with lock:
            yield roots
    finally:
        if outer:
            del _closing_scope.roots
            roots.clear()


def _close_all(items):
    _attempt_all(item.close for item in items)


def _shutdown() -> None:
    with _lock:
        browsers = list(_browsers)
    _close_all(browsers)
    _pyv8c.shutdown()


Environment: TypeAlias = dict[str, dict[str, object]]
Input: TypeAlias = str | PathLike[str] | Environment | None
LoadState: TypeAlias = Literal["commit", "domcontentloaded", "load"]


def _input(value: Input | TransportInput) -> str | None:
    if value is None:
        return None
    if isinstance(value, dict):
        return json.dumps(value, allow_nan=False)
    return Path(value).read_text(encoding="utf-8")


def _transport(
    value: TransportInput,
    base: _pyv8c.Transport | None = None,
    profiles: str | None = None,
) -> _pyv8c.Transport | None:
    if value is None and base is not None:
        return base
    if hasattr(_pyv8c, "Transport"):
        return _pyv8c.Transport(_input(value), base, profiles)
    if value is not None:
        raise _pyv8c.NativeError("Network support was not built into this wheel")
    return None


def _lifecycle(browser, name: str, **fields) -> None:
    if browser._logs is not None and browser._state is not _State.CLOSED:
        browser._logs._automatic(name, **fields)


class Browser:
    def __init__(
        self,
        *,
        idl_path: str | PathLike[str] | None = None,
        tls_profiles_path: str | PathLike[str] | None = None,
        environment: Input = None,
        transport: TransportInput = None,
        trace: bool | TraceConfig = False,
        log: LogConfig | None = None,
        _log_executor: Executor | None = None,
    ):
        _pyv8c.guard()
        self._trace = _resolve(trace)
        tls_profiles = (
            Path(__file__).with_name("tls_profiles.json")
            if tls_profiles_path is None
            else Path(tls_profiles_path)
        ).read_text(encoding="utf-8")
        self._transport = _transport(transport, profiles=tls_profiles)
        default = Path(__file__).parent / "idl" / "idl.zip"
        raw = (default if idl_path is None else Path(idl_path)).read_bytes()
        self._idl = _pyv8c.FrozenIdl(raw)
        self._version = self._idl.version
        self._environment_input = _input(environment)
        self._environment = _pyv8c.Environment(self._version, self._environment_input)
        self._default: Profile | None = None
        self._profiles: weakref.WeakSet[Profile] | set[Profile] = weakref.WeakSet()
        self._state = _State.OPEN
        self._closing = threading.Lock()
        self._lock = threading.RLock()
        if self._trace is not None and log is None:
            log = LogConfig(console=True)
        self._log_executor = _log_executor
        self._logs = None if log is None else Logs(log, _log_executor)
        with _lock:
            _browsers.add(self)

    def _ensure_trace_logging(self) -> None:
        if self._logs is None:
            with self._lock:
                if self._state is not _State.OPEN:
                    raise _closed("Browser")
                if self._logs is None:
                    self._logs = Logs(LogConfig(console=True), self._log_executor)

    @property
    def idl_version(self) -> str:
        return self._version

    @property
    def logs(self) -> Logs | None:
        return self._logs

    @property
    def transport_capabilities(self) -> TransportCapabilities | None:
        return None if self._transport is None else json.loads(self._transport.capabilities())

    @property
    def environment(self) -> Environment:
        return json.loads(self._environment.json)

    @property
    def transport(self) -> Transport | None:
        return None if self._transport is None else json.loads(self._transport.json)

    @property
    def closed(self) -> bool:
        return self._state is _State.CLOSED

    def __enter__(self) -> Self:
        return self

    def __exit__(self, exc_type, exc, tb) -> bool:
        try:
            self.close()
        except BaseException as close_error:
            if exc is None:
                raise
            exc.add_note(f"Browser close failed: {close_error}")
        return False

    def new_profile(
        self,
        *,
        environment: Input = None,
        transport: TransportInput = None,
        loader: Hook | None = None,
        interceptor: Hook | None = None,
        trace: bool | TraceConfig | None = None,
        user_data_dir: str | PathLike[str] | None = None,
        persist_session_cookies: bool = False,
    ) -> Profile:
        _pyv8c.guard()
        with self._lock:
            if self._state is not _State.OPEN:
                raise _closed("Browser")
            profile = Profile(
                self,
                environment,
                transport=transport,
                loader=loader,
                interceptor=interceptor,
                trace=trace,
                user_data_dir=user_data_dir,
                persist_session_cookies=persist_session_cookies,
            )
            self._profiles.add(profile)
        return profile

    def new_page(self, *, trace: bool | TraceConfig | None = None) -> Page:
        _pyv8c.guard()
        with self._lock:
            if self._state is not _State.OPEN:
                raise _closed("Browser")
            if self._default is None or self._default._state is not _State.OPEN:
                self._default = self.new_profile()
            profile = self._default
        return profile.new_page(trace=trace)

    def close(self) -> None:
        _pyv8c.guard()
        with _closing_tree(self._closing):
            if self.closed:
                # The native writer caches its terminal result for every closer.
                if self._logs is not None:
                    self._logs._close()
                return
            with self._lock:
                self._state = _State.CLOSING
                # Retain children across a failed join. Never wait for a Profile
                # under the Browser lock: trace startup can take it in reverse.
                self._profiles = set(self._profiles)
            _lifecycle(self, "browser.closing", profiles=len(self._profiles))
            try:
                _close_all(self._profiles)
            except BaseException:
                _lifecycle(self, "browser.close.incomplete")
                raise
            _lifecycle(self, "browser.resources.closed")
            # A log error is reported after the writer has stopped. It cannot
            # be retried like a failed child join, including during atexit.
            failure = None
            if self._logs is not None:
                try:
                    self._logs._close()
                except LogError as error:
                    failure = error
            with self._lock:
                self._profiles.clear()
                self._default = None
                self._state = _State.CLOSED
            with _lock:
                _browsers.discard(self)
            if failure is not None:
                raise failure


class Profile:
    def __init__(
        self,
        browser: Browser,
        environment: Input = None,
        *,
        transport: TransportInput = None,
        loader: Hook | None = None,
        interceptor: Hook | None = None,
        trace: bool | TraceConfig | None = None,
        user_data_dir: str | PathLike[str] | None = None,
        persist_session_cookies: bool = False,
    ):
        if not isinstance(persist_session_cookies, bool):
            raise TypeError("persist_session_cookies must be a bool")
        resolved_dir: str | None = None
        if user_data_dir is None:
            if persist_session_cookies:
                raise ValueError("persist_session_cookies requires user_data_dir")
        else:
            raw_dir = os.fspath(user_data_dir)
            if not isinstance(raw_dir, str):
                raise TypeError("user_data_dir must be a str or os.PathLike[str]")
            if not raw_dir:
                raise ValueError("user_data_dir must be non-empty")
            resolved_dir = raw_dir
        self.browser = browser
        self._trace = _resolve(trace, browser._trace)
        if self._trace is not None:
            browser._ensure_trace_logging()
        self._transport = _transport(transport, browser._transport)
        self._environment = (
            browser._environment
            if environment is None
            else _pyv8c.Environment(
                browser.idl_version, browser._environment_input, _input(environment)
            )
        )
        self._lock = threading.RLock()
        self._network: _pyv8c.Network | None
        if self._transport is not None:
            self._hooks = (_bind(interceptor), _bind(loader))
            self._network = self._make_network(
                self._environment,
                user_data_dir=resolved_dir,
                persist_session_cookies=persist_session_cookies,
            )
        elif interceptor is not None or loader is not None or resolved_dir is not None:
            raise _pyv8c.NativeError("Network support was not built into this wheel")
        else:
            self._network = None
        try:
            self.overrides = _Overrides(self)
            self._cookies = Cookies(self, self._require_network)
            self._state = _State.OPEN
            self._closing = threading.Lock()
            self._pages: weakref.WeakSet[Page] | set[Page] = weakref.WeakSet()
        except BaseException:
            if self._network is not None:
                self._network.release_persistence()
            raise

    def _require_network(self) -> _pyv8c.Network:
        with self._lock:
            if self._closed:
                raise _closed("Profile")
            if self._network is None:
                raise _pyv8c.NativeError("Network support was not built into this wheel")
            return self._network

    @property
    def cookies(self) -> Cookies:
        return self._cookies

    @property
    def _closed(self) -> bool:
        return self._state is not _State.OPEN or self.browser._state is not _State.OPEN

    @property
    def closed(self) -> bool:
        return self._state is _State.CLOSED

    def _make_network(
        self,
        environment: _pyv8c.Environment,
        *,
        user_data_dir: str | None = None,
        persist_session_cookies: bool = False,
    ) -> _pyv8c.Network:
        assert self._transport is not None
        return _pyv8c.Network(
            environment,
            self._transport,
            *(weakref.proxy(fn) if fn else None for fn in self._hooks),
            logs=None if self.browser._logs is None else self.browser._logs._native,
            user_data_dir=user_data_dir,
            persist_session_cookies=persist_session_cookies,
        )

    def _apply_override_environment(
        self, environment: _pyv8c.Environment, headers_changed: bool
    ) -> None:
        if headers_changed and self._network is not None:
            assert self._transport is not None
            network = self._network.reconfigure(
                environment,
                self._transport,
                *(weakref.proxy(fn) if fn else None for fn in self._hooks),
                logs=None if self.browser._logs is None else self.browser._logs._native,
            )
            self._network.close()
            self._network = network
        self._environment = environment

    def flush(self) -> None:
        _pyv8c.guard()
        with self._lock:
            if self._closed:
                raise _closed("Profile")
            network = self._network
        if network is not None:
            network.flush()

    @property
    def environment(self) -> Environment:
        return json.loads(self._environment.json)

    @property
    def transport(self) -> Transport | None:
        return None if self._transport is None else json.loads(self._transport.json)

    def __enter__(self) -> Self:
        return self

    def __exit__(self, exc_type, exc, tb) -> bool:
        try:
            self.close()
        except BaseException as close_error:
            if exc is None:
                raise
            exc.add_note(f"Profile close failed: {close_error}")
        return False

    def new_page(self, *, trace: bool | TraceConfig | None = None) -> Page:
        _pyv8c.guard()
        with self._lock:
            if self._closed:
                raise _closed("Profile")
            page = Page(self, trace=trace)
            self._pages.add(page)
        return page

    def unimplemented(self, *, reset: bool = False) -> dict[str, int]:
        """Count unimplemented IDL calls across active pages, optionally resetting each page."""
        _pyv8c.guard()
        with self._lock:
            if self._closed:
                raise _closed("Profile")
            pages = list(self._pages)
        counts: Counter[str] = Counter()
        for page in pages:
            counts.update(json.loads(page._page.diagnostics(reset)))
        return dict(counts)

    def close(self) -> None:
        _pyv8c.guard()
        with _closing_tree(self._closing) as roots:
            with self._lock:
                if self._state is _State.CLOSED:
                    return
                self._state = _State.CLOSING
                self._pages = set(self._pages)
                pages = list(self._pages)
            _lifecycle(self.browser, "profile.closing", python_object=id(self), pages=len(pages))
            actions = [page._page.request_close for page in pages]
            if self._network is not None:
                actions.append(self._network.close)
            actions.extend(page.close for page in pages)
            try:
                _attempt_all(actions)
            except BaseException:
                _lifecycle(self.browser, "profile.close.incomplete", python_object=id(self))
                raise
            with self._lock:
                network = self._network
            if network is not None:
                try:
                    network.flush()
                except BaseException:
                    _lifecycle(self.browser, "profile.close.incomplete", python_object=id(self))
                    raise
                network.release_persistence()
            with self._lock:
                self._network = None
                roots.append(self._hooks)
                self._hooks = (None, None)
                self.overrides._close(roots)
                self._state = _State.CLOSED
            _lifecycle(self.browser, "profile.closed", python_object=id(self))


MouseButton: TypeAlias = Literal["left", "middle", "right"]


class Mouse:
    def __init__(self, page: Page):
        self._page = page

    def move(self, x: float, y: float, *, steps: int = 1, timeout: float = 30) -> None:
        self._page._page.mouse_move(x, y, steps, timeout)

    def _move(
        self, x: float, y: float, *, steps: int = 1, timeout: float = 30
    ) -> OperationHandle[None]:
        return OperationHandle(self._page, self._page._page.submit_mouse_move(x, y, steps, timeout))

    def down(
        self, *, button: MouseButton = "left", click_count: int = 1, timeout: float = 30
    ) -> None:
        self._page._page.mouse_down(button, click_count, timeout)

    def _down(
        self, *, button: MouseButton = "left", click_count: int = 1, timeout: float = 30
    ) -> OperationHandle[None]:
        return OperationHandle(
            self._page, self._page._page.submit_mouse_down(button, click_count, timeout)
        )

    def up(
        self, *, button: MouseButton = "left", click_count: int = 1, timeout: float = 30
    ) -> None:
        self._page._page.mouse_up(button, click_count, timeout)

    def _up(
        self, *, button: MouseButton = "left", click_count: int = 1, timeout: float = 30
    ) -> OperationHandle[None]:
        return OperationHandle(
            self._page, self._page._page.submit_mouse_up(button, click_count, timeout)
        )

    def click(
        self,
        x: float,
        y: float,
        *,
        button: MouseButton = "left",
        click_count: int = 1,
        delay: float = 0,
        timeout: float = 30,
    ) -> None:
        self._page._page.mouse_click(x, y, button, click_count, delay, timeout)

    def _click(
        self,
        x: float,
        y: float,
        *,
        button: MouseButton = "left",
        click_count: int = 1,
        delay: float = 0,
        timeout: float = 30,
    ) -> OperationHandle[None]:
        return OperationHandle(
            self._page,
            self._page._page.submit_mouse_click(x, y, button, click_count, delay, timeout),
        )

    def wheel(self, delta_x: float, delta_y: float, *, timeout: float = 30) -> None:
        self._page._page.mouse_wheel(delta_x, delta_y, timeout)

    def _wheel(
        self, delta_x: float, delta_y: float, *, timeout: float = 30
    ) -> OperationHandle[None]:
        return OperationHandle(
            self._page, self._page._page.submit_mouse_wheel(delta_x, delta_y, timeout)
        )


class Keyboard:
    def __init__(self, page: Page):
        self._page = page

    def down(self, key: str, *, timeout: float = 30) -> None:
        self._page._page.keyboard_down(key, timeout)

    def _down(self, key: str, *, timeout: float = 30) -> OperationHandle[None]:
        return OperationHandle(self._page, self._page._page.submit_keyboard_down(key, timeout))

    def up(self, key: str, *, timeout: float = 30) -> None:
        self._page._page.keyboard_up(key, timeout)

    def _up(self, key: str, *, timeout: float = 30) -> OperationHandle[None]:
        return OperationHandle(self._page, self._page._page.submit_keyboard_up(key, timeout))

    def press(self, key: str, *, delay: float = 0, timeout: float = 30) -> None:
        self._page._page.keyboard_press(key, delay, timeout)

    def _press(self, key: str, *, delay: float = 0, timeout: float = 30) -> OperationHandle[None]:
        return OperationHandle(
            self._page, self._page._page.submit_keyboard_press(key, delay, timeout)
        )

    def type(self, text: str, *, delay: float = 0, timeout: float = 30) -> None:
        self._page._page.keyboard_type(text, delay, timeout)

    def _type(self, text: str, *, delay: float = 0, timeout: float = 30) -> OperationHandle[None]:
        return OperationHandle(
            self._page, self._page._page.submit_keyboard_type(text, delay, timeout)
        )

    def insert_text(self, text: str, *, timeout: float = 30) -> None:
        self._page._page.keyboard_insert_text(text, timeout)

    def _insert_text(self, text: str, *, timeout: float = 30) -> OperationHandle[None]:
        return OperationHandle(
            self._page, self._page._page.submit_keyboard_insert_text(text, timeout)
        )


class Page:
    def __init__(self, profile: Profile, *, trace: bool | TraceConfig | None = None):
        self.profile = profile
        self._trace = _resolve(trace, profile._trace)
        if self._trace is not None:
            profile.browser._ensure_trace_logging()
        entries, self._extensions = profile.overrides._snapshot()
        self._page = _pyv8c.NativePage(
            profile.browser._idl,
            profile._environment,
            entries,
            profile._network,
            self._trace._command() if self._trace is not None else None,
            profile.browser._logs._native if profile.browser._logs is not None else None,
        )
        self._state = _State.OPEN
        self._mouse = Mouse(self)
        self._keyboard = Keyboard(self)
        self._lock = threading.RLock()
        self._closing = threading.Lock()

    @property
    def mouse(self) -> Mouse:
        return self._mouse

    @property
    def keyboard(self) -> Keyboard:
        return self._keyboard

    @property
    def closed(self) -> bool:
        return self._state is _State.CLOSED

    @property
    def url(self) -> str:
        return self._page.url

    @property
    def origin(self) -> str:
        return self._page.origin

    def __enter__(self) -> Self:
        return self

    def __exit__(self, exc_type, exc, tb) -> bool:
        try:
            self.close()
        except BaseException as close_error:
            if exc is None:
                raise
            exc.add_note(f"Page close failed: {close_error}")
        return False

    @property
    def trace(self) -> bool:
        return json.loads(self._page.trace('{"op":"enabled"}'))

    @trace.setter
    def trace(self, enabled: bool) -> None:
        self.set_trace(enabled)

    def set_trace(self, enabled: bool) -> None:
        if enabled and self.profile.browser._logs is None:
            raise RuntimeError(
                "enable Trace through Browser(trace=True) or configure Browser(log=...) before creating the Page"
            )
        self._page.trace(_toggle(enabled))

    def goto(self, url: str, timeout: float = 30, *, wait_until: LoadState = "load") -> str:
        self._check_network()
        return self._page.goto(url, timeout, wait_until)

    def _navigate(
        self, url: str, timeout: float, wait_until: LoadState = "load"
    ) -> OperationHandle[str]:
        self._check_network()
        return OperationHandle(self, self._page.submit_navigation(url, timeout, wait_until))

    def wait_for_load_state(self, state: LoadState = "load", timeout: float = 30) -> None:
        self._check_network()
        self._page.wait_for_load_state(state, timeout)

    def _wait_for_load_state(
        self, state: LoadState = "load", timeout: float = 30
    ) -> OperationHandle[None]:
        self._check_network()
        return OperationHandle(self, self._page.submit_load_state(state, timeout))

    def _check_network(self) -> None:
        if self.profile._closed:
            raise _closed("Profile")
        if self.profile._network is None:
            raise _pyv8c.NativeError("Network support was not built into this wheel")

    def evaluate(
        self, source: str, timeout: float | None = 30, *, filename: str | None = None
    ) -> str:
        return self._page.evaluate(source, timeout, filename)

    def evaluate_json(
        self, source: str, timeout: float | None = 30, *, filename: str | None = None
    ) -> Any:
        return json.loads(self._page.evaluate_json(source, timeout, filename))

    def _submit_json(
        self, source: str, timeout: float | None = 30, *, filename: str | None = None
    ) -> OperationHandle[str]:
        return OperationHandle(self, self._page.submit_json(source, timeout, filename))

    def set_content(
        self,
        html: str,
        *,
        url: str = "about:blank",
        timeout: float = 30,
        wait_until: LoadState = "load",
    ) -> None:
        self._check_network()
        self._page.set_content(html, url, timeout, wait_until)

    def _set_content(
        self,
        html: str,
        url: str = "about:blank",
        timeout: float = 30,
        wait_until: LoadState = "load",
    ) -> OperationHandle[str]:
        self._check_network()
        return OperationHandle(self, self._page.submit_content(html, url, timeout, wait_until))

    def wait_for(self, expression: str, timeout: float = 30) -> None:
        self._page.wait_for(expression, timeout)

    def _wait_for(self, expression: str, timeout: float = 30) -> OperationHandle[None]:
        return OperationHandle(self, self._page.submit_wait_for(expression, timeout))

    def wait_for_selector(self, selector: str, *, timeout: float = 30) -> None:
        self._page.wait_for_selector(selector, timeout)

    def _wait_for_selector(self, selector: str, timeout: float = 30) -> OperationHandle[None]:
        return OperationHandle(self, self._page.submit_wait_for_selector(selector, timeout))

    def hover(self, selector: str, *, force: bool = False, timeout: float = 30) -> None:
        self._page.hover(selector, force, timeout)

    def _hover(
        self, selector: str, *, force: bool = False, timeout: float = 30
    ) -> OperationHandle[None]:
        return OperationHandle(self, self._page.submit_hover(selector, force, timeout))

    def click(
        self,
        selector: str,
        *,
        button: MouseButton = "left",
        click_count: int = 1,
        delay: float = 0,
        force: bool = False,
        timeout: float = 30,
    ) -> None:
        self._page.click(selector, button, click_count, delay, force, timeout)

    def _click(
        self,
        selector: str,
        *,
        button: MouseButton = "left",
        click_count: int = 1,
        delay: float = 0,
        force: bool = False,
        timeout: float = 30,
    ) -> OperationHandle[None]:
        return OperationHandle(
            self,
            self._page.submit_click(selector, button, click_count, delay, force, timeout),
        )

    def press(
        self,
        selector: str,
        key: str,
        *,
        delay: float = 0,
        force: bool = False,
        timeout: float = 30,
    ) -> None:
        self._page.press(selector, key, delay, force, timeout)

    def _press(
        self,
        selector: str,
        key: str,
        *,
        delay: float = 0,
        force: bool = False,
        timeout: float = 30,
    ) -> OperationHandle[None]:
        return OperationHandle(
            self,
            self._page.submit_press(selector, key, delay, force, timeout),
        )

    def type(
        self,
        selector: str,
        text: str,
        *,
        delay: float = 0,
        force: bool = False,
        timeout: float = 30,
    ) -> None:
        self._page.type_text(selector, text, delay, force, timeout)

    def _type(
        self,
        selector: str,
        text: str,
        *,
        delay: float = 0,
        force: bool = False,
        timeout: float = 30,
    ) -> OperationHandle[None]:
        return OperationHandle(
            self,
            self._page.submit_type_text(selector, text, delay, force, timeout),
        )

    def fill(
        self,
        selector: str,
        value: str,
        *,
        force: bool = False,
        timeout: float = 30,
    ) -> None:
        self._page.fill(selector, value, force, timeout)

    def _fill(
        self,
        selector: str,
        value: str,
        *,
        force: bool = False,
        timeout: float = 30,
    ) -> OperationHandle[None]:
        return OperationHandle(
            self,
            self._page.submit_fill(selector, value, force, timeout),
        )

    def submit(
        self, source: str, timeout: float | None = 30, *, filename: str | None = None
    ) -> OperationHandle[str]:
        return OperationHandle(self, self._page.submit(source, timeout, filename))

    def replace_document(self) -> int:
        self._check_network()
        return self._page.replace_document()

    @staticmethod
    def _response(status, data, fields, final) -> Response:
        return Response(
            status, bytes(data), tuple((name, bytes(value)) for name, value in fields), final
        )

    def _request(
        self,
        url: str,
        *,
        method: str = "GET",
        headers: HeaderInput | None = None,
        params: QueryParams | None = None,
        json: Any = None,
        body: bytes | bytearray | memoryview | None = None,
        cors_origin: str | None = None,
        credentials: str = "include",
        timeout: float = 30,
    ):
        if cors_origin is not None or credentials != "include":
            raise NotImplementedError("CORS and custom credentials modes are not available")
        self._check_network()
        target, header_pairs, payload = _prepare_request_payload(
            url,
            headers=headers,
            params=params,
            json_body=json,
            body=body,
        )
        request = Request(target, method, header_pairs, payload)
        return request, timeout

    def _fetch_args(
        self,
        url: str,
        *,
        method: str = "GET",
        headers: HeaderInput | None = None,
        params: QueryParams | None = None,
        json: Any = None,
        body: bytes | bytearray | memoryview | str | None = None,
        mode: Literal["cors", "no-cors", "same-origin"] | None = None,
        credentials: Literal["omit", "same-origin", "include"] | None = None,
        redirect: Literal["follow", "error", "manual"] | None = None,
        timeout: float = 30,
    ):
        self._check_network()
        payload = _prepare_fetch_payload(
            url,
            method=method,
            headers=headers,
            params=params,
            json_body=json,
            body=body,
            mode=mode,
            credentials=credentials,
            redirect=redirect,
        )
        return payload, timeout

    def request(self, url: str, **kwargs: Unpack[RequestOptions]) -> Response:
        return self._response(*self._page.request(*self._request(url, **kwargs)))

    def submit_request(
        self, url: str, **kwargs: Unpack[RequestOptions]
    ) -> OperationHandle[Response]:
        op = self._page.submit_request(*self._request(url, **kwargs))
        return OperationHandle(self, op, self._response)

    def fetch(self, url: str, **kwargs: Unpack[FetchOptions]) -> Response:
        return self._response(*self._page.fetch(*self._fetch_args(url, **kwargs)))

    def _fetch(self, url: str, **kwargs: Unpack[FetchOptions]) -> OperationHandle[Response]:
        op = self._page.submit_fetch(*self._fetch_args(url, **kwargs))
        return OperationHandle(self, op, self._response)

    def close(self) -> None:
        _pyv8c.guard()
        with _closing_tree(self._closing) as roots:
            with self._lock:
                if self._state is _State.CLOSED:
                    return
                self._state = _State.CLOSING
            _lifecycle(self.profile.browser, "page.closing", python_object=id(self))
            try:
                self._page.close()
            except BaseException:
                _lifecycle(self.profile.browser, "page.close.incomplete", python_object=id(self))
                raise
            with self._lock:
                self._state = _State.CLOSED
            _lifecycle(self.profile.browser, "page.closed", python_object=id(self))
            with self.profile._lock:
                self.profile._pages.discard(self)
            if self._extensions is not None:
                self._extensions.close(roots)
