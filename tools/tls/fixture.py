"""仅绑定 loopback 的 HTTP/WS/TLS 与认证代理夹具；输出机器可读证据。"""

import argparse
import base64
import datetime
import gzip
import hashlib
import ipaddress
import json
import platform
import select
import socket
import socketserver
import ssl
import struct
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit


class State:
    def __init__(self):
        self.lock = threading.Lock()
        self.events = []
        self.connections = 0
        self.active = set()
        self.proxies = 0

    def record(self, **event):
        with self.lock:
            self.events.append(event)


STATE = State()


class Origin(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def setup(self):
        super().setup()
        self.connection.settimeout(8)
        with STATE.lock:
            STATE.connections += 1
            self.identity = STATE.connections
            STATE.active.add(self.identity)

    def finish(self):
        try:
            super().finish()
        finally:
            with STATE.lock:
                STATE.active.discard(self.identity)

    def log_message(self, *args):
        pass

    def response(self, status, body, **headers):
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        for key, value in headers.items():
            self.send_header(key.replace("_", "-"), value)
        self.end_headers()
        self.wfile.write(body)
        self.wfile.flush()

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path in ("/post302", "/post307"):
            self.response(int(self.path[-3:]), b"", Location="./body#fragment")
            return
        self.response(200, body)

    def do_GET(self):
        path = urlsplit(self.path).path
        if path == "/body":
            self.response(200, b"GET")
            return
        if path == "/loop":
            self.response(308, b"", Location="/loop")
            return
        if path == "/jar":
            self.response(302, b"", Location="read", Set_Cookie="session=local; Path=/; HttpOnly")
            return
        if path == "/read":
            self.response(200, self.headers.get("Cookie", "").encode())
            return
        if path == "/cors":
            self.response(
                200,
                self.headers.get("Origin", "").encode(),
                Access_Control_Allow_Origin="https://fixture.invalid",
                Access_Control_Allow_Credentials="true",
            )
            return
        if path == "/connection":
            self.response(200, str(self.identity).encode())
            return
        if path == "/missing":
            self.send_response(404)
            self.send_header("Content-Length", "3")
            self.send_header("Set-Cookie", "a=1")
            self.send_header("Set-Cookie", "b=2")
            self.end_headers()
            self.wfile.write(b"404")
            return
        if path in ("/stall-count", "/stall-closed"):
            event = "stall_entered" if path == "/stall-count" else "stall_disconnected"
            with STATE.lock:
                count = sum(e["kind"] == event for e in STATE.events)
            self.response(200, str(count).encode())
            return
        if path == "/stats":
            with STATE.lock:
                result = list(STATE.events)
            self.response(200, json.dumps(result).encode())
            return
        if path == "/stall":
            STATE.record(kind="stall_entered", connection=self.identity)
            if self.connection.recv(1) == b"":
                STATE.record(kind="stall_disconnected", connection=self.identity)
            self.close_connection = True
            return
        if path == "/redirect":
            self.response(302, b"", Location="/echo")
            return
        if path == "/gzip":
            self.response(200, gzip.compress(b"compressed"), Content_Encoding="gzip")
            return
        if path == "/cookie":
            self.response(200, b"cookie", Set_Cookie="probe=stored; Path=/")
            return
        metadata = dict(
            headers=dict((k.lower(), v) for k, v in self.headers.items()),
            connection=self.identity,
            tls=self.connection.version() if isinstance(self.connection, ssl.SSLSocket) else None,
        )
        if path in ("/ws", "/managed", "/peer-close", "/ignore-close", "/break"):
            STATE.record(kind="ws_open", path=path, **metadata)
            accept = base64.b64encode(
                hashlib.sha1(
                    (
                        self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
                    ).encode()
                ).digest()
            ).decode()
            self.send_response(101)
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header("Sec-WebSocket-Accept", accept)
            self.send_header("Sec-WebSocket-Protocol", "probe")
            self.send_header("Set-Cookie", "handshake=received; Path=/read; HttpOnly; Secure")
            self.end_headers()
            self.wfile.flush()
            self.close_connection = True
            if path == "/peer-close":
                self.frame(8, b"\x03\xe8bye")
            if path == "/break":
                return
            while True:
                head = self.rfile.read(2)
                if not head:
                    STATE.record(kind="ws_dropped", connection=self.identity)
                    return
                first, second = head
                size = second & 127
                if size == 126:
                    size = struct.unpack("!H", self.rfile.read(2))[0]
                elif size == 127:
                    size = struct.unpack("!Q", self.rfile.read(8))[0]
                if size > 1024 * 1024 or not second & 128:
                    raise ValueError("invalid client test frame")
                mask = self.rfile.read(4)
                payload = self.rfile.read(size)
                payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
                opcode = first & 15
                if opcode == 8:
                    if path == "/ignore-close":
                        STATE.record(kind="close_ignored", connection=self.identity)
                        continue
                    if path == "/peer-close":
                        STATE.record(kind="peer_ack", payload=payload.hex())
                        return
                    self.frame(8, payload)
                    STATE.record(kind="ws_close", connection=self.identity)
                    return
                if opcode == 9:
                    self.frame(10, payload)
                elif opcode == 1 and payload == b"burst":
                    for number in range(40):
                        self.frame(1, str(number).encode())
                elif opcode == 1 and payload == b"ping-me":
                    self.frame(9, b"alive")
                elif opcode == 10 and payload == b"alive":
                    self.frame(1, b"pong-ok")
                elif opcode == 1 and payload == b"fragment":
                    self.frame(1, b"frag", final=False)
                    self.frame(0, b"mented")
                else:
                    self.frame(opcode, payload)
        else:
            self.response(200, json.dumps(metadata).encode())

    def frame(self, opcode, payload, final=True):
        header = bytes([(128 if final else 0) | opcode])
        header += (
            bytes([len(payload)])
            if len(payload) < 126
            else b"\x7e" + struct.pack("!H", len(payload))
        )
        self.wfile.write(header + payload)
        self.wfile.flush()


class Proxy(socketserver.StreamRequestHandler):
    def setup(self):
        super().setup()
        with STATE.lock:
            STATE.proxies += 1

    def finish(self):
        try:
            super().finish()
        finally:
            with STATE.lock:
                STATE.proxies -= 1

    def handle(self):
        self.connection.settimeout(8)
        first = self.rfile.readline()
        if not first:
            return
        headers = []
        while (line := self.rfile.readline()) not in (b"\r\n", b""):
            headers.append(line)
        if (
            self.server.require_auth
            and b"Proxy-Authorization: Basic cHJvYmU6c2VjcmV0\r\n".lower()
            not in [h.lower() for h in headers]
        ):
            self.wfile.write(
                b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=probe\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            return
        method, target, version = first.decode().strip().split(" ")
        if method == "CONNECT":
            host, port = target.rsplit(":", 1)
        else:
            url = urlsplit(target)
            host, port = url.hostname, url.port
        if host != "127.0.0.1" or int(port) not in self.server.allowed_ports:
            raise ValueError("proxy target outside fixture")
        STATE.record(kind="proxy", method=method, target=target)
        with socket.create_connection((host, int(port)), timeout=5) as upstream:
            if method == "CONNECT":
                self.wfile.write(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                self.wfile.flush()
            else:
                url = urlsplit(target)
                path = url.path or "/"
                if url.query:
                    path += "?" + url.query
                upstream.sendall(
                    f"{method} {path} {version}\r\n".encode()
                    + b"".join(
                        h for h in headers if not h.lower().startswith(b"proxy-authorization:")
                    )
                    + b"\r\n"
                )
            # The fixtures use GET/upgrade and CONNECT, so no pipelined request body.
            while True:
                ready, _, _ = select.select([self.connection, upstream], [], [], 8)
                if not ready:
                    raise TimeoutError("proxy fixture idle timeout")
                for source in ready:
                    data = source.recv(65536)
                    if not data:
                        return
                    (upstream if source is self.connection else self.connection).sendall(data)


class ProxyServer(socketserver.ThreadingTCPServer):
    require_auth = True
    allow_reuse_address = True
    daemon_threads = True


def certificate(directory, *, localhost=False, key_type="rsa"):
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec, rsa
    from cryptography.x509.oid import NameOID

    directory.mkdir(exist_ok=True, parents=True)
    if key_type == "rsa":
        key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    elif key_type == "ecdsa":
        key = ec.generate_private_key(ec.SECP256R1())
    else:
        raise ValueError(f"unsupported fixture key type: {key_type}")
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "loopback probe")])
    now = datetime.datetime.now(datetime.timezone.utc)
    names = [x509.IPAddress(ipaddress.ip_address("127.0.0.1"))]
    if localhost:
        names.append(x509.DNSName("localhost"))
    cert = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - datetime.timedelta(minutes=1))
        .not_valid_after(now + datetime.timedelta(days=1))
        .add_extension(
            x509.SubjectAlternativeName(names),
            False,
        )
        .add_extension(x509.BasicConstraints(ca=True, path_length=None), True)
        .sign(key, hashes.SHA256())
    )
    cert_path, key_path = directory / "ca.pem", directory / "key.pem"
    cert_path.write_bytes(cert.public_bytes(serialization.Encoding.PEM))
    key_path.write_bytes(
        key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
    )
    return cert_path, key_path


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--runtime", action="store_true")
    parser.add_argument("--websocket", action="store_true")
    args = parser.parse_args()
    root = Path(__file__).resolve().parent
    if args.runtime or args.websocket:
        root = root.parents[1]
    directory = args.output.resolve().parent
    directory.mkdir(parents=True, exist_ok=True)
    # HTTP and WebSocket probes can run concurrently in the same build tree.
    with tempfile.TemporaryDirectory(dir=directory) as temporary:
        run_probe(args, root, Path(temporary))


def run_probe(args, root, directory):
    cert, key = certificate(directory)
    plain = ThreadingHTTPServer(("127.0.0.1", 0), Origin)
    secure = ThreadingHTTPServer(("127.0.0.1", 0), Origin)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    context.set_alpn_protocols(["http/1.1"])
    secure.socket = context.wrap_socket(secure.socket, server_side=True)
    proxy = ProxyServer(("127.0.0.1", 0), Proxy)
    proxy.allowed_ports = {plain.server_port, secure.server_port}
    servers = [plain, secure, proxy]
    threads = [threading.Thread(target=s.serve_forever, daemon=True) for s in servers]
    for thread in threads:
        thread.start()
    record = dict(
        passed=False,
        versions=dict(wreq="6.0.0-rc.31", wreq_util="3.0.0-rc.14"),
        platform=platform.platform(),
        python=platform.python_version(),
        binary_sha256=hashlib.sha256(args.binary.read_bytes()).hexdigest(),
        lock_sha256=hashlib.sha256((root / "Cargo.lock").read_bytes()).hexdigest(),
    )
    try:
        process = subprocess.run(
            [
                str(args.binary.resolve()),
                *(["--http"] if args.runtime else []),
                *(["--websocket"] if args.websocket else []),
                str(plain.server_port),
                str(secure.server_port),
                str(proxy.server_address[1]),
                str(cert),
            ],
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=60,
        )
        record.update(returncode=process.returncode, stdout=process.stdout, stderr=process.stderr)
        if process.returncode:
            raise RuntimeError(process.stderr)
        record["client"] = json.loads(process.stdout)
        record["passed"] = record["client"]["passed"]
    finally:
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            with STATE.lock:
                if not STATE.active and STATE.proxies == 0:
                    break
            time.sleep(0.01)
        with STATE.lock:
            record["active_origin_connections_after_exit"] = len(STATE.active)
            record["active_proxy_connections_after_exit"] = STATE.proxies
        for server in servers:
            server.shutdown()
            server.server_close()
        for thread in threads:
            thread.join(timeout=5)
        record["fixture_threads_stopped"] = all(not t.is_alive() for t in threads)
        record["events"] = STATE.events
        if args.runtime:
            methods = {e["method"] for e in STATE.events if e["kind"] == "proxy"}
            dropped = sum(e["kind"] == "stall_disconnected" for e in STATE.events)
            record["passed"] &= methods == {"GET", "CONNECT"} and dropped == 5
        if args.websocket:
            events = STATE.events
            opened = [e for e in events if e["kind"] == "ws_open"]
            record["passed"] &= (
                {e["method"] for e in events if e["kind"] == "proxy"} == {"GET", "CONNECT"}
                and sum(e["kind"] == "ws_close" for e in events) == 4
                and sum(e["kind"] == "ws_dropped" for e in events) == 5
                and any(e["kind"] == "stall_disconnected" for e in events)
                and any(e["kind"] == "close_ignored" for e in events)
                and any(e["kind"] == "peer_ack" and e["payload"] == "03e8627965" for e in events)
                and any(e["tls"] for e in opened)
                and all(
                    e["headers"].get("origin")
                    == (
                        "https://" + e["headers"]["host"]
                        if e["path"] == "/managed"
                        else "https://fixture.invalid"
                    )
                    and e["headers"].get("cookie") == "session=local"
                    and "proxy-authorization" not in e["headers"]
                    for e in opened
                )
            )
        record["passed"] = (
            record["passed"]
            and record["fixture_threads_stopped"]
            and record["active_origin_connections_after_exit"] == 0
            and record["active_proxy_connections_after_exit"] == 0
        )
        args.output.write_text(json.dumps(record, ensure_ascii=False, indent=2), encoding="utf-8")
    if not record["passed"]:
        raise RuntimeError("Network probe or fixture cleanup failed; see result JSON")
    print(args.output)


if __name__ == "__main__":
    main()
