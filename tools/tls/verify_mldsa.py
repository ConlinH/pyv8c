"""Verify TLS 1.3 server signatures and certificate chains on loopback (OpenSSL 3.5+)."""

import argparse
import json
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

SCHEMES = {
    "rsa_pss_rsae_sha256": ("rsa:2048", 0x0804),
    "mldsa44": ("ML-DSA-44", 0x0904),
    "mldsa65": ("ML-DSA-65", 0x0905),
    "mldsa87": ("ML-DSA-87", 0x0906),
}


def issue(openssl, directory, key_type):
    def run(*args):
        result = subprocess.run([openssl, *args], cwd=directory, timeout=10, stderr=subprocess.PIPE)
        if result.returncode:
            raise RuntimeError(result.stderr.decode(errors="replace"))

    req = ["req", "-new", "-newkey", key_type, "-noenc", "-batch"]
    root = ["-x509", "-days", "1", "-subj", "/CN=Probe CA", "-keyout", "ca.key", "-out", "ca.pem"]
    run(
        *req,
        *root,
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign",
    )
    run(*req, "-subj", "/CN=Probe Server", "-keyout", "server.key", "-out", "server.csr")
    sign = ["x509", "-req", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-days", "1"]
    # Keep the issuer and public key fixed, changing only the SAN and serial number.
    for serial, name in enumerate(("127.0.0.1", "127.0.0.2"), start=1):
        (directory / "leaf.cnf").write_text(
            "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\n"
            f"extendedKeyUsage=serverAuth\nsubjectAltName=IP:{name}\n",
            encoding="ascii",
        )
        run(*sign, "-set_serial", str(serial), "-extfile", "leaf.cnf", "-out", f"{name}.pem")
    return (directory / "ca.pem").read_text(encoding="ascii")


def expect_certificate_alert(ctx, conn, evidence):
    # BoringSSL verifies the chain on receipt of CertificateVerify. A TCP close
    # with unread Finished data can lose the fatal alert on Windows. Deliver
    # OpenSSL's records through CertificateVerify and require the precise alert
    # before Finished. Successful cases use the full, ordinary handshake.
    incoming, outgoing = ssl.MemoryBIO(), ssl.MemoryBIO()
    tls = ctx.wrap_bio(incoming, outgoing, server_side=True)
    while True:
        data = conn.recv(16384)
        if not data:
            raise AssertionError("peer closed without a certificate alert")
        incoming.write(data)
        try:
            tls.do_handshake()
        except ssl.SSLWantReadError:
            if not outgoing.pending:
                continue
            flight = outgoing.read()
            boundary = evidence["certificate_verify_end"]
            assert 0 < boundary < len(flight)
            conn.sendall(flight[:boundary])
        else:
            raise AssertionError("invalid certificate accepted")


def serve(listener, directory, scheme, bad_name, expect_rejection=False):
    evidence = {}
    sent = 0

    def record(sock, direction, version, kind, message, data):
        nonlocal sent
        if direction != "write":
            return
        if kind == 256:  # OpenSSL SSL3_RT_HEADER, before each outgoing record
            sent += len(data) + int.from_bytes(data[3:5], "big")
        # CertificateVerify carries the selected scheme after the four-byte handshake header.
        elif kind == 22 and message == 15:
            evidence["signature"] = int.from_bytes(data[4:6], "big")
            if expect_rejection:
                evidence["certificate_verify_end"] = sent

    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.minimum_version = ctx.maximum_version = ssl.TLSVersion.TLSv1_3
    ctx.set_server_sigalgs(scheme)
    cert = "127.0.0.2.pem" if bad_name else "127.0.0.1.pem"
    ctx.load_cert_chain(directory / cert, directory / "server.key")
    ctx._msg_callback = record
    conn, _ = listener.accept()
    with conn:
        conn.settimeout(4)
        try:
            if expect_rejection:
                expect_certificate_alert(ctx, conn, evidence)
            with ctx.wrap_socket(conn, server_side=True) as tls:
                evidence["tls"] = tls.version()
                with tls.makefile("rb") as request:
                    assert request.readline(8192) == b"GET / HTTP/1.1\r\n"
                    while (header := request.readline(8192)) != b"\r\n":
                        assert header
                tls.sendall(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\nok")
        except ssl.SSLError as error:
            evidence["failure"] = error.reason
    return evidence


def exchange(directory, scheme, case, ca):
    from pyv8c import Browser, NativeError

    config = {"tls": {"min_version": "1.3"}}
    if case != "untrusted":
        config["tls"]["ca_pem"] = ca
    if case in ("chrome145", "chrome154"):
        config["tls_profile"] = case
    elif case == "incompatible":
        config["tls"]["sigalgs"] = ["rsa_pss_rsae_sha256"]
    else:
        config["tls"]["sigalgs"] = [scheme]
    with Browser(transport=config) as browser, socket.create_server(("127.0.0.1", 0)) as listener:
        page = browser.new_page()
        listener.settimeout(5)
        with ThreadPoolExecutor(max_workers=1) as pool:
            server = pool.submit(
                serve,
                listener,
                directory,
                scheme,
                case == "wrong_host",
                case in ("untrusted", "wrong_host"),
            )
            try:
                result = page.request(f"https://127.0.0.1:{listener.getsockname()[1]}/", timeout=4)
            except NativeError as error:
                evidence = server.result()
                evidence["client_error"] = str(error)
            else:
                assert result.status == 200 and result.body == b"ok", result
                evidence = server.result()
    incompatible = case == "incompatible" or (case == "chrome145" and scheme.startswith("mldsa"))
    accepted = not incompatible and case in ("explicit", "chrome145", "chrome154")
    assert ("client_error" not in evidence) == accepted, (scheme, case, evidence)
    if incompatible:
        assert evidence.get("failure") == "NO_SHARED_SIGNATURE_ALGORITHMS", evidence
        assert "signature" not in evidence, evidence
    else:
        assert evidence.get("signature") == SCHEMES[scheme][1], (scheme, case, evidence)
        if accepted:
            assert evidence.get("tls") == "TLSv1.3" and "failure" not in evidence, evidence
        else:
            expected = (
                "TLSV1_ALERT_UNKNOWN_CA" if case == "untrusted" else "SSLV3_ALERT_BAD_CERTIFICATE"
            )
            assert "tls" not in evidence and evidence.get("failure") == expected, evidence
    return evidence


def probe(openssl, work):
    results = {}
    for scheme, (key_type, _) in SCHEMES.items():
        directory = Path(work) / scheme
        directory.mkdir()
        ca = issue(openssl, directory, key_type)
        cases = ["explicit", "chrome145", "chrome154", "untrusted", "wrong_host"]
        if scheme.startswith("mldsa"):
            cases.append("incompatible")
        results[scheme] = {case: exchange(directory, scheme, case, ca) for case in cases}
    return {
        "python": sys.version.split()[0],
        "server": ssl.OPENSSL_VERSION,
        "results": results,
        "passed": True,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--python", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument(
        "--openssl", type=Path, help="OpenSSL 3.5+ for issuing temporary certificates"
    )
    args = parser.parse_args()
    openssl = args.openssl or shutil.which("openssl")
    if not openssl and (git := shutil.which("git")):
        openssl = Path(git).resolve().parents[1] / "mingw64/bin/openssl.exe"
    if not openssl or not Path(openssl).is_file():
        parser.error("set --openssl to an OpenSSL 3.5+ executable")
    args.output.parent.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=args.output.parent) as work:
        result = subprocess.run(
            [args.python, "-IB", __file__, "--probe", Path(openssl).resolve(), work],
            text=True,
            stdout=subprocess.PIPE,
            timeout=90,
            check=True,
        )
    report = json.loads(result.stdout)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report))


if __name__ == "__main__":
    if sys.argv[1:2] == ["--probe"]:
        print(json.dumps(probe(*sys.argv[2:])))
    else:
        main()
