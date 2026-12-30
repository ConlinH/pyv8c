"""Synchronous owner-local references for explicit Web API overrides."""

from __future__ import annotations

import json
import math
from collections.abc import Callable
from typing import Any

from . import _pyv8c


class _Undefined:
    __slots__ = ()

    def __repr__(self) -> str:
        return "undefined"

    def __bool__(self) -> bool:
        return False


undefined = _Undefined()


class _BigInt(int):
    """Preserve the type of a JS BigInt returned unchanged."""


class _Thrown(Exception):
    """Keep the exact thrown JS value in the engine until callback return."""

    def __init__(self, scope: _OverrideScope, index: int):
        super().__init__("JavaScript operation threw")
        self.scope = scope
        self.index = index


# Reuse the encoder options. Each encode() owns its circular-reference tracking.
_encoder = json.JSONEncoder(allow_nan=False, separators=(",", ":"))


def _encode_json(value: Any) -> str:
    data = _encoder.encode(value)
    if len(data) > 1024 * 1024:  # ensure_ascii=True
        raise ValueError("Web API override result exceeds 1 MiB")
    return data


class WebObject:
    """Borrowed JS value. Attribute/item operations access the live receiver."""

    __slots__ = ("_scope", "_index", "_brand", "_receiver")

    def __init__(self, scope: _OverrideScope, index: int, brand: str, receiver: int | None = None):
        object.__setattr__(self, "_scope", scope)
        object.__setattr__(self, "_index", index)
        object.__setattr__(self, "_brand", brand)
        object.__setattr__(self, "_receiver", receiver)

    @property
    def interface(self) -> str:
        return self._brand

    def __getattr__(self, key: str) -> Any:
        return self[key]

    def __getitem__(self, key: str | int) -> Any:
        return self._scope._access(["get", self._index, str(key)], self._index)

    def __setattr__(self, key: str, value: Any) -> None:
        if key in self.__slots__ or key == "interface":
            raise AttributeError(key)
        self[key] = value

    def __setitem__(self, key: str | int, value: Any) -> None:
        self._scope._access(["set", self._index, str(key), self._scope._encode(value)])

    def __call__(self, *args: Any) -> Any:
        return self._scope._access(
            ["call", self._index, self._receiver, *(self._scope._encode(v) for v in args)]
        )


class _OverrideScope:
    """One invocation. All references expire together, even on error."""

    __slots__ = ("_ticket", "_refs", "_this", "_global_this", "_args")

    def __init__(self, ticket: int, encoded: list[Any]):
        self._ticket = ticket
        self._refs: dict[tuple[int, int | None], WebObject] = {}
        receiver, global_this, *args = encoded
        self._this: WebObject = self._decode(receiver)
        self._global_this: WebObject = self._decode(global_this)
        self._args = tuple(self._decode(v) for v in args)

    def _check(self) -> None:
        if not self._ticket:
            raise ReferenceError("WebObject reference has expired")

    @property
    def this(self) -> WebObject:
        self._check()
        return self._this

    @property
    def global_this(self) -> WebObject:
        self._check()
        return self._global_this

    @property
    def args(self) -> tuple[Any, ...]:
        self._check()
        return self._args

    @property
    def window(self) -> WebObject:
        return self.global_this.window

    @property
    def document(self) -> WebObject:
        return self.global_this.document

    def original(self) -> Any:
        """Invoke the original binding with the unmodified JS receiver and arguments."""
        self._check()
        return self._decode(json.loads(_pyv8c._override_access(self._ticket, '["original"]')))

    def _factory(self, name: str, handle: int) -> tuple[int, WebObject]:
        self._check()
        response = json.loads(
            _pyv8c._override_access(self._ticket, _encode_json(["factory", name, str(handle)]))
        )
        if response[0] == "x":
            raise _Thrown(self, response[1])
        return response[0], self._decode(response[1])

    def _access(self, request: list[Any], receiver: int | None = None) -> Any:
        self._check()
        response = _pyv8c._override_access(self._ticket, _encode_json(request))
        return self._decode(json.loads(response), receiver)

    def _decode(self, value: list[Any], receiver: int | None = None) -> Any:
        tag = value[0]
        if tag == "v":
            return value[1]
        if tag == "u":
            return undefined
        if tag == "b":
            return _BigInt(value[1], 16)
        if tag == "n":
            return float(value[1])
        if tag == "x":
            raise _Thrown(self, value[1])
        if tag != "r":
            raise ValueError("Invalid override value")
        index, brand = value[1:]
        # A method needs its base object for JS this binding.
        key = (index, receiver if brand == "Function" else None)
        if key not in self._refs:
            self._refs[key] = WebObject(self, index, brand, key[1])
        return self._refs[key]

    def _encode(self, value: Any) -> list[Any]:
        if isinstance(value, WebObject):
            if value._scope is not self or not self._ticket:
                raise ReferenceError("Foreign or expired WebObject")
            return ["r", value._index]
        if value is undefined:
            return ["u"]
        if isinstance(value, _BigInt):
            return ["b", format(value, "x")]
        if isinstance(value, float):
            if not math.isfinite(value):
                return [
                    "n",
                    "NaN" if math.isnan(value) else "Infinity" if value > 0 else "-Infinity",
                ]
            if value == 0 and math.copysign(1, value) < 0:
                return ["n", "-0"]
        return ["v", value]


def _invoke(ctx: _OverrideScope, fn: Callable[..., Any], *args: Any) -> str:
    try:
        return _encode_json(ctx._encode(fn(ctx, *args)))
    except _Thrown as error:
        if error.scope is not ctx:
            raise ReferenceError("Expired JavaScript exception") from error
        return _encode_json(["x", error.index])
    finally:
        ctx._ticket = 0
        ctx._refs.clear()
        del ctx._this, ctx._global_this, ctx._args
