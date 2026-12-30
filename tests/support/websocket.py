"""Shared loopback WebSocket peer for pytest and real browser comparisons."""

from __future__ import annotations

import base64
import hashlib
import json
import socket
import struct
import threading

WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


INVALID_FRAMES = {
    "reserved": b"\xc1\x00",
    "masked": b"\x81\x80\x00\x00\x00\x00",
    "text": b"\x81\x01\xff",
    "close-size": b"\x88\x01\x01",
    "close-code": b"\x88\x02\x03\xee",
    "close-text": b"\x88\x03\x03\xe8\xff",
}


def _recv_exact(conn, n):
    buf = bytearray()
    while len(buf) < n:
        chunk = conn.recv(n - len(buf))
        if not chunk:
            return None
        buf.extend(chunk)
    return bytes(buf)


def _send_frame(conn, fin, opcode, payload):
    b0 = (0x80 if fin else 0) | opcode
    length = len(payload)
    if length < 126:
        header = bytes([b0, length])
    elif length <= 0xFFFF:
        header = bytes([b0, 126]) + struct.pack("!H", length)
    else:
        header = bytes([b0, 127]) + struct.pack("!Q", length)
    conn.sendall(header + payload)


def _recv_frame(conn):
    head = _recv_exact(conn, 2)
    if not head:
        return None
    opcode = head[0] & 0x0F
    masked = (head[1] & 0x80) != 0
    length = head[1] & 0x7F
    if length == 126:
        ext = _recv_exact(conn, 2)
        if not ext:
            return None
        length = struct.unpack("!H", ext)[0]
    elif length == 127:
        ext = _recv_exact(conn, 8)
        if not ext:
            return None
        length = struct.unpack("!Q", ext)[0]
    mask = _recv_exact(conn, 4) if masked else b""
    if masked and mask is None:
        return None
    data = _recv_exact(conn, length)
    if data is None:
        return None
    if masked:
        data = bytes(b ^ mask[i & 3] for i, b in enumerate(data))
    return opcode, data


class LoopbackWsServer:
    def __init__(self):
        self._sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._sock.bind(("127.0.0.1", 0))
        self._sock.listen(128)
        self._sock.settimeout(0.2)
        self.port = self._sock.getsockname()[1]
        self._stop = threading.Event()
        self._lock = threading.Lock()
        self._threads = []
        self._thread = threading.Thread(target=self._serve, daemon=True)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, *args):
        self._stop.set()
        self._thread.join(timeout=2)
        self._sock.close()
        with self._lock:
            threads = list(self._threads)
        for t in threads:
            t.join(timeout=2)

    def _serve(self):
        while not self._stop.is_set():
            try:
                conn, _ = self._sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            t = threading.Thread(target=self._handle, args=(conn,), daemon=True)
            with self._lock:
                self._threads.append(t)
            t.start()

    def _handle(self, conn):
        conn.settimeout(5.0)
        try:
            raw = bytearray()
            while b"\r\n\r\n" not in raw:
                chunk = conn.recv(4096)
                if not chunk:
                    return
                raw.extend(chunk)
                if len(raw) > 65536:
                    return
            header_text = raw.split(b"\r\n\r\n", 1)[0].decode("latin-1")
            lines = header_text.split("\r\n")
            path = lines[0].split(" ", 2)[1]
            headers = {}
            for line in lines[1:]:
                if ":" in line:
                    k, v = line.split(":", 1)
                    headers[k.strip().lower()] = v.strip()
            key = headers.get("sec-websocket-key", "")
            accept = base64.b64encode(hashlib.sha1((key + WS_GUID).encode()).digest()).decode()
            if path == "/silent":
                self._stop.wait()
                return
            if path == "/hang":
                self._stop.wait(2.0)
                return
            extra = []
            if path == "/proto":
                req = [p.strip() for p in headers.get("sec-websocket-protocol", "").split(",")]
                if "chat" in req:
                    extra.append("Sec-WebSocket-Protocol: chat")
            elif path == "/mismatch":
                extra.append("Sec-WebSocket-Protocol: wrong-proto")
            elif path == "/cookie":
                extra.append("Set-Cookie: ws_resp=from_ws; Path=/")
            resp = "\r\n".join(
                [
                    "HTTP/1.1 101 Switching Protocols",
                    "Upgrade: websocket",
                    "Connection: Upgrade",
                    f"Sec-WebSocket-Accept: {accept}",
                    *extra,
                    "",
                    "",
                ]
            )
            conn.sendall(resp.encode("latin-1"))
            if path.startswith("/invalid/"):
                if _recv_frame(conn) is not None:
                    conn.sendall(INVALID_FRAMES[path.removeprefix("/invalid/")])
                    _recv_frame(conn)
                return
            if path == "/drop":
                _recv_frame(conn)
                return
            if path == "/cookie":
                payload = json.dumps(
                    {"origin": headers.get("origin", ""), "cookie": headers.get("cookie", "")}
                ).encode("utf-8")
                _send_frame(conn, True, 1, payload)
            if path == "/frag-ping":
                if _recv_frame(conn) is None:
                    return
                _send_frame(conn, False, 1, b"Hel")
                _send_frame(conn, True, 9, b"pg")
                _send_frame(conn, True, 0, b"lo")
                pong = _recv_frame(conn)
                if pong and pong[0] == 10:
                    _send_frame(conn, True, 1, b"pong:" + pong[1])
                close_f = _recv_frame(conn)
                if close_f and close_f[0] == 8:
                    _send_frame(conn, True, 8, close_f[1])
                return
            while not self._stop.is_set():
                frame = _recv_frame(conn)
                if frame is None:
                    break
                op, data = frame
                if op == 8:
                    if len(data) >= 2:
                        code = struct.unpack("!H", data[:2])[0]
                        _send_frame(conn, True, 8, struct.pack("!H", code) + data[2:])
                    else:
                        _send_frame(conn, True, 8, b"")
                    break
                if op in (1, 2):
                    _send_frame(conn, True, op, data)
                elif op == 9:
                    _send_frame(conn, True, 10, data)
        except OSError:
            pass
        finally:
            conn.close()
