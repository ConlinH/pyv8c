"""HTTP request/response snapshots and Profile transport settings."""

from __future__ import annotations

import codecs
import json
from collections.abc import Callable, Mapping, Sequence
from os import PathLike
from typing import Any, Literal, NamedTuple, TypeAlias, TypedDict
from urllib.parse import urlencode, urlsplit, urlunsplit

_EchGrease = Literal["default", "aes_128_gcm", "chacha20_poly1305", "nss_pre_3_127", "nss_3_127"]


class CipherSuites(TypedDict, total=False):
    """Ordered cipher names. TLS 1.2 accepts BoringSSL and IANA names."""

    tls12: list[str]
    tls13: list[str]


class TLSOptions(TypedDict, total=False):
    min_version: Literal["1.2", "1.3"] | None
    max_version: Literal["1.2", "1.3"] | None
    ca_pem: str | None
    cipher_suites: CipherSuites
    curves: list[str]
    sigalgs: list[str]
    key_shares: list[str]
    extension_order: list[str]
    permute_extensions: bool | None
    certificate_compression: list[Literal["brotli"]]
    grease_sigalgs: bool | None
    grease: bool | None
    alpn_protocols: list[Literal["h2", "http/1.1"]] | None
    alps_protocols: list[Literal["h2", "http/1.1"]]
    alps_use_new_codepoint: bool | None
    session_ticket: bool | None
    ech_grease: _EchGrease | None
    ocsp_stapling: bool | None
    signed_cert_timestamps: bool | None
    record_size_limit: int | None
    pre_shared_key: bool | None
    psk_dhe_ke: bool | None
    psk_skip_session_ticket: bool | None
    renegotiation: bool | None
    delegated_credentials: list[str]
    trust_anchors: list[str] | None
    server_padding: int | None


class Transport(TypedDict, total=False):
    """Common transport settings plus optional advanced TLS controls."""

    tls_profile: str | None
    tls: TLSOptions
    connect_timeout_ms: int | None
    read_timeout_ms: int | None
    proxy: str | None


TransportInput: TypeAlias = str | PathLike[str] | Transport | None


class TransportCapabilities(TypedDict):
    proxy_schemes: list[str]
    timeout_fields: list[str]
    tls_versions: list[str]
    tls_profiles: list[str]
    tls_fields: list[str]
    tls12_iana_names: dict[str, str]
    cipher_suites: CipherSuites
    curves: list[str]
    key_shares: list[str]
    sigalgs: list[str]
    extension_order: list[str]
    certificate_compression: list[Literal["brotli"]]
    alpn_protocols: list[Literal["h2", "http/1.1"]]
    alps_protocols: list[Literal["h2", "http/1.1"]]
    ech_grease: list[_EchGrease]
    delegated_credentials: list[str]
    defaults: Transport
    notes: dict[str, str]


HeaderInput: TypeAlias = Mapping[str, str] | Sequence[tuple[str, str]]
QueryScalar: TypeAlias = str | int | float | bool
QueryParams: TypeAlias = (
    Mapping[str, QueryScalar | Sequence[QueryScalar]] | Sequence[tuple[str, QueryScalar]]
)

_FETCH_MODES = ("cors", "no-cors", "same-origin")
_FETCH_CREDENTIALS = ("omit", "same-origin", "include")
_FETCH_REDIRECTS = ("follow", "error", "manual")


def _response_charset(headers: tuple[tuple[str, bytes], ...]) -> str:
    for name, raw in headers:
        if name.lower() != "content-type":
            continue
        text = raw.decode("latin-1")
        for part in text.split(";")[1:]:
            key, sep, value = part.strip().partition("=")
            if sep and key.strip().lower() == "charset":
                candidate = value.strip().strip('"').strip("'")
                if not candidate:
                    continue
                try:
                    return codecs.lookup(candidate).name
                except LookupError:
                    continue
    return "utf-8"


def _normalize_headers(headers: HeaderInput | None) -> list[tuple[str, str]]:
    if headers is None:
        return []
    if isinstance(headers, (str, bytes, bytearray)):
        raise TypeError("headers must be a mapping or sequence of (name, value) pairs")
    raw_items: list[tuple[Any, Any]]
    if isinstance(headers, Mapping):
        raw_items = list(headers.items())
    elif isinstance(headers, Sequence):
        raw_items = []
        for item in headers:
            if not isinstance(item, tuple) or len(item) != 2:
                raise TypeError("headers sequence entries must be (name, value) tuples")
            raw_items.append(item)
    else:
        raise TypeError("headers must be a mapping or sequence of (name, value) pairs")
    pairs: list[tuple[str, str]] = []
    for name, value in raw_items:
        if not isinstance(name, str) or not isinstance(value, str):
            raise TypeError("header names and values must be strings")
        pairs.append((name, value))
    return pairs


def _stringify_param(value: Any) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (str, int, float)):
        return str(value)
    raise TypeError(f"unsupported query parameter value type: {type(value).__name__}")


def _apply_params(url: str, params: QueryParams | None) -> str:
    if params is None:
        return url
    if isinstance(params, (str, bytes, bytearray)):
        raise TypeError("params must be a mapping or sequence of (key, value) pairs")
    pairs: list[tuple[str, str]] = []
    if isinstance(params, Mapping):
        for key, value in params.items():
            if not isinstance(key, str):
                raise TypeError("query parameter keys must be strings")
            if isinstance(value, (list, tuple)):
                for item in value:
                    pairs.append((key, _stringify_param(item)))
            else:
                pairs.append((key, _stringify_param(value)))
    elif isinstance(params, Sequence):
        for entry in params:
            if not isinstance(entry, tuple) or len(entry) != 2:
                raise TypeError("params sequence entries must be (key, value) tuples")
            key, value = entry
            if not isinstance(key, str):
                raise TypeError("query parameter keys must be strings")
            pairs.append((key, _stringify_param(value)))
    else:
        raise TypeError("params must be a mapping or sequence of (key, value) pairs")
    if not pairs:
        return url
    parts = urlsplit(url)
    encoded = urlencode(pairs)
    query = f"{parts.query}&{encoded}" if parts.query else encoded
    return urlunsplit((parts.scheme, parts.netloc, parts.path, query, parts.fragment))


def _bytes_body(body: bytes | bytearray | memoryview) -> bytes:
    if isinstance(body, (bytes, bytearray, memoryview)):
        return bytes(body)
    raise TypeError("body must be bytes-like")


def _ensure_json_content_type(headers: list[tuple[str, str]]) -> None:
    if not any(name.lower() == "content-type" for name, _ in headers):
        headers.append(("content-type", "application/json"))


def _prepare_request_payload(
    url: str,
    *,
    headers: HeaderInput | None,
    params: QueryParams | None,
    json_body: Any,
    body: bytes | bytearray | memoryview | None,
) -> tuple[str, tuple[tuple[str, str], ...], bytes]:
    if json_body is not None and body is not None:
        raise ValueError("cannot specify both json and body")
    target = _apply_params(url, params)
    header_pairs = _normalize_headers(headers)
    if json_body is not None:
        payload = json.dumps(json_body, allow_nan=False).encode("utf-8")
        _ensure_json_content_type(header_pairs)
    elif body is not None:
        payload = _bytes_body(body)
    else:
        payload = b""
    return target, tuple(header_pairs), payload


def _validate_choice(name: str, value: str | None, allowed: tuple[str, ...]) -> str | None:
    if value is None:
        return None
    if value not in allowed:
        choices = ", ".join(repr(item) for item in allowed)
        raise ValueError(f"{name} must be one of {choices}")
    return value


def _prepare_fetch_payload(
    url: str,
    *,
    method: str,
    headers: HeaderInput | None,
    params: QueryParams | None,
    json_body: Any,
    body: bytes | bytearray | memoryview | str | None,
    mode: str | None,
    credentials: str | None,
    redirect: str | None,
) -> tuple[
    str,
    str,
    list[tuple[str, str]],
    bytes | None,
    str | None,
    str | None,
    str | None,
    str | None,
]:
    if json_body is not None and body is not None:
        raise ValueError("cannot specify both json and body")
    target = _apply_params(url, params)
    header_pairs = _normalize_headers(headers)
    body_bytes: bytes | None = None
    body_text: str | None = None
    if json_body is not None:
        body_text = json.dumps(json_body, allow_nan=False)
        _ensure_json_content_type(header_pairs)
    elif isinstance(body, str):
        body_text = body
    elif body is not None:
        body_bytes = _bytes_body(body)
    return (
        target,
        method,
        header_pairs,
        body_bytes,
        body_text,
        _validate_choice("mode", mode, _FETCH_MODES),
        _validate_choice("credentials", credentials, _FETCH_CREDENTIALS),
        _validate_choice("redirect", redirect, _FETCH_REDIRECTS),
    )


class Request(NamedTuple):
    url: str
    method: str
    headers: tuple[tuple[str, str], ...]
    body: bytes


class Response(NamedTuple):
    status: int
    body: bytes = b""
    headers: tuple[tuple[str, bytes], ...] = ()
    url: str = ""

    @property
    def ok(self) -> bool:
        return 200 <= self.status < 300

    @property
    def text(self) -> str:
        encoding = _response_charset(self.headers)
        return self.body.decode(encoding, errors="replace")

    def json(self) -> Any:
        return json.loads(self.body.decode("utf-8-sig"))


class Cookie(NamedTuple):
    name: str
    value: str
    domain: str
    path: str = "/"
    secure: bool = False
    http_only: bool = False
    host_only: bool = True
    same_site: str = ""
    expires: float | None = None


class Cookies:
    """Host view over a Profile's Rust cookie store."""

    def __init__(self, profile, require_network):
        self._profile = profile
        self._require_network = require_network

    def get(self, url: str, *, include_http_only: bool = True) -> tuple[Cookie, ...]:
        net = self._require_network()
        rows = net.cookies_for(url, include_http_only)
        return tuple(Cookie(*row) for row in rows)

    def header_for(self, url: str, *, include_http_only: bool = True) -> str:
        net = self._require_network()
        return net.cookie_header(url, include_http_only)

    def clear(
        self,
        *,
        url: str | None = None,
        domain: str | None = None,
        path: str | None = None,
        name: str | None = None,
    ) -> int:
        net = self._require_network()
        return net.clear_cookies(url, domain, path, name)


class RequestOptions(TypedDict, total=False):
    method: str
    headers: HeaderInput | None
    params: QueryParams | None
    json: Any
    body: bytes | bytearray | memoryview | None
    credentials: str
    cors_origin: str | None
    timeout: float


class FetchOptions(TypedDict, total=False):
    method: str
    headers: HeaderInput | None
    params: QueryParams | None
    json: Any
    body: bytes | bytearray | memoryview | str | None
    mode: Literal["cors", "no-cors", "same-origin"] | None
    credentials: Literal["omit", "same-origin", "include"] | None
    redirect: Literal["follow", "error", "manual"] | None
    timeout: float


Hook: TypeAlias = Callable[[Request], Response | None]


def _bind(callback: Hook | None):
    if callback is None:
        return None
    if not callable(callback):
        raise TypeError("Expected a callable HTTP hook")

    def run(url, method, headers, body):
        value = callback(Request(url, method, tuple(headers), bytes(body)))
        if value is not None and not isinstance(value, Response):
            raise TypeError("Expected Response or None from HTTP hook")
        return value

    return run
