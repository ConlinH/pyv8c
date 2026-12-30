"""Class declarations for Profile.overrides. No browser state lives here."""

from __future__ import annotations

import inspect
import json
import threading
import weakref
from collections.abc import Callable
from typing import Any

from . import _pyv8c
from ._override_scope import WebObject, _encode_json, _invoke, _OverrideScope

_current = threading.local()
_binding_lock = threading.Lock()
_pending = object()


class _Native:
    __slots__ = ("_scope", "_getter")

    def __init__(self, ctx: _OverrideScope, getter: str | None):
        object.__setattr__(self, "_scope", ctx)
        object.__setattr__(self, "_getter", getter)

    def __getattr__(self, name: str) -> Any:
        if name == self._getter:
            return self._scope.original()
        return self._scope._access(["native_get", name], self._scope.this._index)

    def __setattr__(self, name: str, value: Any) -> None:
        self._scope._access(["native_set", name, self._scope._encode(value)])


class WebAPI:
    """An explicit, per-receiver extension. Keep only private Python state on self."""

    __slots__ = ("_binding", "__weakref__")

    @property
    def _context(self) -> _OverrideScope:
        frame = getattr(_current, "frame", None)
        if frame is None or frame[0] is not self:
            raise ReferenceError("WebAPI receiver is not active on this thread")
        return frame[1]

    def _original(self) -> Any:
        """Call the current native member with its original receiver and arguments."""
        return self._context.original()

    @property
    def _native(self) -> _Native:
        return _Native(self._context, _current.frame[2])

    @property
    def _window(self) -> WebObject:
        return self._context.window

    @property
    def _document(self) -> WebObject:
        return self._context.document

    @property
    def _this(self) -> WebObject:
        return self._context.this


class _Member:
    """Unbound descriptors are resolved once, before the first page."""

    def __init__(self, cls, key, kind, fn, attach):
        _validate_function(fn)
        self.cls = cls
        self.kind = kind
        self.getter = key if kind == "getter" else None
        self.fn = fn
        self.attach = attach

    def bind(self, instances: Instances) -> Callable[[int, str], str]:
        owner = weakref.ref(instances)

        def dispatch(ticket: int, data: str) -> str:
            roots = owner()
            if roots is None:
                raise ReferenceError("Page closed")
            # A zero ticket delivers a batch of retired native identities, outside V8 GC.
            if not ticket:
                for handle in json.loads(data):
                    roots.objects.pop(handle, None)
                return ""
            args = json.loads(data)
            handle = args.pop(0)
            ctx = _OverrideScope(ticket, args)
            return _invoke(ctx, roots.call, handle, self)

        return dispatch


class Instances:
    """Page-owned roots, visible to Python GC. The engine holds only callback IDs."""

    def __init__(self, classes: dict[str, type[WebAPI]]):
        self.classes = classes
        self.objects: dict[int, dict[type, WebAPI]] = {}
        self.callbacks: list[Callable] = []

    def close(self, roots: list) -> None:
        roots.extend((self.callbacks, self.objects, self.classes))
        self.callbacks, self.objects, self.classes = [], {}, {}

    def call(self, ctx, handle, member):
        args = ctx.args
        if member.kind == "static":
            return self.result(ctx, member.fn(*args))
        cls = member.cls
        group = self.objects.get(handle)
        if group is None:
            self.objects[handle] = group = {}
        instance = group.get(cls)
        created = instance is None
        if created:
            instance = object.__new__(cls)
            WebAPI._binding.__set__(instance, (weakref.ref(self), handle))
            group[cls] = instance
        parent = getattr(_current, "frame", None)
        _current.frame = (instance, ctx, member.getter)
        initializing = created
        try:
            if created and member.kind != "init":
                if member.attach is not None and member.attach(instance) is not None:
                    raise TypeError("Web API initializer must return None")
                initializing = False
            value = member.fn(instance, *args)
            if member.kind == "init" and value is not None:
                raise TypeError("__init__ must return None")
            return self.result(ctx, value)
        except BaseException:
            if initializing:
                del group[cls]
                if not group:
                    self.objects.pop(handle, None)
            raise
        finally:
            _current.frame = parent

    def result(self, ctx, value):
        if not isinstance(value, WebAPI):
            return value
        cls = type(value)
        if self.classes.get(cls.__name__) is not cls:
            raise TypeError(f"Unregistered Web API result: {cls.__name__}")
        # Claim a Python result before entering V8: the factory releases the GIL.
        # Access the base slot directly; user descriptors must not run under this lock.
        slot = WebAPI._binding
        with _binding_lock:
            try:
                binding = slot.__get__(value)
            except AttributeError:
                binding = None
                slot.__set__(value, _pending)
        if binding is _pending:
            raise ReferenceError("Web API instance is already being bound")
        if binding is not None:
            owner, handle = binding
            if owner() is not self or self.objects.get(handle, {}).get(cls) is not value:
                raise ReferenceError("Foreign or expired Web API instance")
            return ctx._factory(cls.__name__, handle)[1]
        try:
            handle, obj = ctx._factory(cls.__name__, 0)
            self.objects[handle] = {cls: value}
            slot.__set__(value, (weakref.ref(self), handle))
            return obj
        except BaseException:
            slot.__delete__(value)
            raise


def _validate_function(fn):
    if (
        not inspect.isfunction(fn)
        or inspect.iscoroutinefunction(fn)
        or inspect.isasyncgenfunction(fn)
        or inspect.isgeneratorfunction(fn)
    ):
        raise TypeError("Web API extensions require synchronous Python functions")


def _initializer(namespace):
    # Parser-created objects and static factories carry no JS constructor arguments.
    init = namespace.get("__init__")
    if init is not None:
        _validate_function(init)
    attach = namespace.get("__attach__")
    if attach is not None:
        _validate_function(attach)
        inspect.signature(attach).bind(None)
        return attach
    if init is not None:
        try:
            inspect.signature(init).bind(None)
        except TypeError:
            return None
    return init


def compile_classes(idl: _pyv8c.FrozenIdl, classes: tuple[type[WebAPI], ...]):
    batch = {}
    types = {}
    for cls in classes:
        if not isinstance(cls, type) or not issubclass(cls, WebAPI) or cls is WebAPI:
            raise TypeError("Expected a WebAPI subclass")
        name = cls.__name__
        if name in types:
            raise ValueError(f"Duplicate Web API class: {name}")
        constructible, callable_object = idl.class_info(name)
        types[name] = cls
        namespace = {}
        for base in reversed(cls.__mro__):
            if base not in (object, WebAPI):
                namespace.update(vars(base))
        if namespace.keys() & {
            "_binding",
            "_context",
            "_original",
            "_native",
            "_document",
            "_window",
            "_this",
        }:
            raise TypeError("Cannot override internal WebAPI attributes")
        attach = _initializer(namespace)
        for key, value in namespace.items():
            if key == "__init__" and constructible:
                members = [("init", value)]
            elif key == "__call__":
                if not callable_object:
                    raise TypeError(f"{name} is not callable")
                members = [("call", value)]
            elif key.startswith("_"):
                continue
            elif isinstance(value, property):
                if value.fdel:
                    raise TypeError("Web IDL has no property deleter")
                members = [("getter", value.fget), ("setter", value.fset)]
            elif isinstance(value, staticmethod):
                members = [("static", value.__func__)]
            elif inspect.isfunction(value):
                members = [("method", value)]
            else:
                batch[name, key, "getter"] = (_encode_json(value), None, None)
                continue
            for kind, fn in members:
                if fn is not None:
                    batch[name, key, "class_" + kind] = (
                        None,
                        _Member(cls, key, kind, fn, attach),
                        None,
                    )
    return batch, types
