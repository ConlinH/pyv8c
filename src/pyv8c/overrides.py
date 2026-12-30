"""Explicit Profile-local Web API extensions stored until the first Realm."""

import weakref
from typing import TypedDict

from . import _pyv8c
from ._override_scope import _encode_json
from .web_api import Instances, WebAPI, compile_classes


class _Accessor(TypedDict, total=False):
    get: str
    set: str


class Overrides:
    def __init__(self, profile):
        self._profile = weakref.ref(profile)
        self._entries = {}
        self._classes = {}
        self._frozen = False

    def register(self, *classes: type[WebAPI]) -> None:
        """Install a batch of WebAPI declarations atomically before the first page."""
        profile = self._profile()
        if profile is None:
            raise _pyv8c.NativeError("Profile is closed")
        self._add(*compile_classes(profile.browser._idl, classes))

    def _add(self, batch, classes=None):
        profile = self._profile()
        if profile is None:
            raise _pyv8c.NativeError("Profile is closed")
        with profile._lock:
            if profile._closed or self._frozen:
                raise _pyv8c.NativeError("Configure Web API overrides before creating a page")
            if classes and self._classes.keys() & classes.keys():
                raise _pyv8c.NativeError("Duplicate Web API class")

            def slot(key):
                kind = key[2].removeprefix("class_")
                return key[:2] + ("method" if kind == "static" else kind,)

            existing = {slot(key) for key in self._entries}
            for key in batch:
                if slot(key) in existing:
                    raise _pyv8c.NativeError(f"duplicate override: {key[0]}.{key[1]} ({key[2]})")
            staged = {**self._entries, **batch}
            entries = [(*key, *target) for key, target in staged.items()]
            environment = profile._environment.with_overrides(profile.browser._idl, entries)
            if environment is not None:
                profile._apply_override_environment(*environment)
            self._entries = staged
            if classes:
                self._classes.update(classes)

    def _snapshot(self):
        # Page creation and profile shutdown already own the Profile lock.
        self._frozen = True
        instances = None
        entries = []
        for key, (value, member, script) in self._entries.items():
            callback = None
            if member is not None:
                if instances is None:
                    instances = Instances(self._classes)
                fn = member.bind(instances)
                instances.callbacks.append(fn)
                callback = weakref.proxy(fn)
            entries.append((*key, value, callback, script))
        return entries, instances

    def _close(self, roots):
        self._frozen = True
        roots.extend((self._entries, self._classes))
        self._entries, self._classes = {}, {}

    @staticmethod
    def _items(values):
        if not isinstance(values, dict):
            raise TypeError("Expected a dictionary keyed by Interface.member")
        for name, value in values.items():
            if not isinstance(name, str):
                raise TypeError("Expected a string key: Interface.member")
            interface, _, member = name.partition(".")
            if not interface or not member or "." in member or "\0" in name:
                raise ValueError("Expected Interface.member")
            yield interface, member, value

    def configure(self, values: dict[str, object]) -> None:
        """Set fixed getter values in one batch without per-access Python callbacks."""
        batch = {}
        for interface, member, value in self._items(values):
            if value is not None and not isinstance(value, (bool, int, float, str, list, tuple)):
                raise TypeError("Expected a JSON override value")
            batch[interface, member, "getter"] = (_encode_json(value), None, None)
        self._add(batch)

    def javascript(self, values: dict[str, str | _Accessor]) -> None:
        """Register JS method expressions or {get, set} accessors as one IDL-checked batch."""
        batch = {}
        for interface, member, value in self._items(values):
            if isinstance(value, str):
                batch[interface, member, "method"] = (None, None, value)
                continue
            if not isinstance(value, dict) or not value or value.keys() - {"get", "set"}:
                raise TypeError(f"Expected a JS method or get/set for {interface}.{member}")
            for action, source in value.items():
                if not isinstance(source, str):
                    raise TypeError(f"Expected a JS function expression for {interface}.{member}")
                kind = "getter" if action == "get" else "setter"
                batch[interface, member, kind] = (None, None, source)
        self._add(batch)
