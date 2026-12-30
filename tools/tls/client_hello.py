"""Loopback TLS interop fixture. Expose algorithm IDs, never raw handshake data."""

import json
import ssl
import struct
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from socketserver import ThreadingMixIn


class _Reader:
    def __init__(self, data):
        self.data = memoryview(data)

    def take(self, count):
        if count > len(self.data):
            raise ValueError("Truncated TLS vector")
        field, self.data = self.data[:count], self.data[count:]
        return field

    def number(self, size=2):
        return int.from_bytes(self.take(size), "big")

    def vector(self, size=2):
        return self.take(self.number(size))

    def ids(self):
        return [n for (n,) in struct.iter_unpack("!H", self.vector())]


def _capture(sock, direction, version, content_type, msg_type, data):
    # OpenSSL supplies an entire handshake message after TCP and record
    # reassembly. Ignore the second ClientHello after a HelloRetryRequest.
    if direction != "read" or content_type != 22 or msg_type != 1 or hasattr(sock, "hello"):
        return
    hello = _Reader(data)
    hello.take(4)  # Handshake header.
    legacy_version = hello.number()
    hello.take(32)  # Random.
    session_id_length = len(hello.vector(1))
    info = dict(cipher=hello.ids(), curves=[], sigalgs=[], key_shares=[], extensions=[])
    info.update(size=len(data), legacy_version=legacy_version, session_id_length=session_id_length)
    info["extension_lengths"] = {}
    hello.vector(1)  # Legacy compression methods.
    extensions = _Reader(hello.vector() if hello.data else b"")
    while extensions.data:
        kind = extensions.number()
        info["extensions"].append(kind)
        payload = _Reader(extensions.vector())
        info["extension_lengths"][kind] = len(payload.data)
        if kind == 10:
            info["curves"] = payload.ids()
        elif kind == 13:
            info["sigalgs"] = payload.ids()
        elif kind in (16, 17513, 17613):
            protocols = _Reader(payload.vector())
            names = []
            while protocols.data:
                names.append(bytes(protocols.vector(1)).decode("ascii"))
            info["alpn" if kind == 16 else "alps"] = names
        elif kind in (27, 43):
            field = "certificate_compression" if kind == 27 else "supported_versions"
            info[field] = [n for (n,) in struct.iter_unpack("!H", payload.vector(1))]
        elif kind == 28:
            info["record_size_limit"] = payload.number()
        elif kind == 34:
            info["delegated_credentials"] = payload.ids()
        elif kind == 45:
            info["psk_modes"] = list(payload.vector(1))
        elif kind == 4832:
            info["server_padding"] = payload.number()
        elif kind == 65037 and payload.number(1) == 0:  # ECH outer
            info["ech_kdf"] = payload.number()
            info["ech_aead"] = payload.number()
        elif kind == 0xCA34:
            ids = _Reader(payload.vector())
            info["trust_anchors"] = []
            while ids.data:
                info["trust_anchors"].append(ids.vector(1).hex())
        elif kind == 51:
            shares = _Reader(payload.vector())
            while shares.data:
                info["key_shares"].append(shares.number())
                info.setdefault("key_lengths", []).append(len(shares.vector()))
    sock.hello = info


class _Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        self.close_connection = True
        body = json.dumps(
            {
                **self.connection.hello,
                "version": self.connection.version(),
                "negotiated_alpn": self.connection.selected_alpn_protocol(),
                "session_reused": self.connection.session_reused,
                "negotiated_cipher": self.connection.cipher()[0],
            }
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionAbortedError, ConnectionResetError, ssl.SSLError):
            # Chrome may close the context after observing response headers.
            pass

    def log_message(self, *args):
        pass


class HelloServer(ThreadingMixIn, HTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def __init__(self, cert, key, timeout=3, tls12_cipher=None, dh_params=None, tls13_cipher=None):
        self.handshake_timeout = timeout
        self.handshakes = []
        self.offers = []
        self.handshake_lock = threading.Lock()
        self.context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.context.load_cert_chain(cert, key)
        if dh_params is not None:
            self.context.load_dh_params(dh_params)
        if tls12_cipher is not None:
            self.context.minimum_version = ssl.TLSVersion.TLSv1_2
            self.context.maximum_version = ssl.TLSVersion.TLSv1_2
            try:
                self.context.set_ciphers(f"{tls12_cipher}:@SECLEVEL=0")
                self.server_cipher_supported = True
            except ssl.SSLError:
                self.context.set_ciphers("ALL:@SECLEVEL=0")
                self.server_cipher_supported = False
        else:
            self.server_cipher_supported = None
        if tls13_cipher is not None:
            self.context.minimum_version = ssl.TLSVersion.TLSv1_3
            self.context.maximum_version = ssl.TLSVersion.TLSv1_3
            self.context.set_ciphersuites(tls13_cipher)
            self.server_cipher_supported = True
        self.cipher_ids = {c["name"]: c["id"] & 0xFFFF for c in self.context.get_ciphers()}
        self.context.set_alpn_protocols(["http/1.1"])

        def capture(sock, direction, version, content_type, msg_type, data):
            had_hello = hasattr(sock, "hello")
            _capture(sock, direction, version, content_type, msg_type, data)
            if not had_hello and hasattr(sock, "hello"):
                with self.handshake_lock:
                    self.offers.append(sock.hello)

        self.context._msg_callback = capture
        super().__init__(("127.0.0.1", 0), _Handler)
        self.url = f"https://127.0.0.1:{self.server_port}/"
        self.thread = threading.Thread(target=self.serve_forever, args=(0.05,))

    def process_request_thread(self, request, client_address):
        with request:
            request.settimeout(self.handshake_timeout)
            try:
                stream = self.context.wrap_socket(request, server_side=True)
            except (ConnectionError, ssl.SSLError, TimeoutError) as error:
                with self.handshake_lock:
                    self.handshakes.append(
                        {
                            "client_hello": getattr(request, "hello", None),
                            "error": str(error),
                            "complete": False,
                        }
                    )
                return  # Includes expected certificate or protocol rejection.
            with self.handshake_lock:
                self.handshakes.append(
                    {
                        "client_hello": getattr(stream, "hello", None),
                        "version": stream.version(),
                        "negotiated_alpn": stream.selected_alpn_protocol(),
                        "cipher": stream.cipher()[0],
                        "complete": True,
                    }
                )
            super().process_request_thread(stream, client_address)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *exc):
        self.shutdown()
        self.thread.join()
        self.server_close()
