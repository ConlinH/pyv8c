"""Python entry to the isolated binding runtime."""

import atexit as _atexit
import os as _os
from contextlib import nullcontext as _nullcontext
from pathlib import Path as _Path

_package = _Path(__file__).resolve().parent
_dll_context = (
    _os.add_dll_directory(str(_package)) if hasattr(_os, "add_dll_directory") else _nullcontext()
)
with _dll_context:
    from . import _pyv8c as _native
    from ._override_scope import WebObject, undefined
    from ._pyv8c import NativeError
    from .logging import LogBackpressureError, LogConfig, LogError, LogReceipt, Logs, LogStats
    from .network import (
        CipherSuites,
        Cookie,
        Cookies,
        FetchOptions,
        Request,
        Response,
        TLSOptions,
        Transport,
    )
    from .operation import OperationHandle
    from .sync_api import Browser, Keyboard, Mouse, Page, Profile, _shutdown
    from .trace import TraceConfig, TraceReader, TraceReport
    from .web_api import WebAPI

_native.initialize(str(_package))
_atexit.register(_shutdown)
__all__ = [
    "OperationHandle",
    "Browser",
    "Profile",
    "Page",
    "Mouse",
    "Keyboard",
    "NativeError",
    "WebAPI",
    "WebObject",
    "undefined",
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
    "LogError",
    "LogBackpressureError",
    "LogReceipt",
    "LogStats",
    "Logs",
]
