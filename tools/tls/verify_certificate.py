"""Run the installed wheel against a one-shot TLS 1.3 certificate compression server."""

import argparse
import json
import os
import ssl
import subprocess
import sys
import tempfile
from pathlib import Path


def build_server(work, bssl):
    source = Path(__file__).with_name("certificate_server.cpp").resolve()
    if sys.platform == "win32":
        # MSVC environment and native build products stay local to the test process.
        build = """
            $ErrorActionPreference = 'Stop'
            $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
            $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
            Import-Module "$vs/Common7/Tools/Microsoft.VisualStudio.DevShell.dll"
            Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64' | Out-Null
            cl /nologo /utf-8 /std:c++17 /EHsc /MD /O2 /I "$env:PROBE_BSSL/include" $env:PROBE_CPP /link "/LIBPATH:$env:PROBE_BSSL/lib" ssl.lib crypto.lib ws2_32.lib bcrypt.lib advapi32.lib
            exit $LASTEXITCODE
        """
        subprocess.run(
            ["pwsh", "-NoProfile", "-Command", build],
            env=dict(os.environ, PROBE_BSSL=str(bssl.resolve()), PROBE_CPP=str(source)),
            cwd=work,
            check=True,
            timeout=60,
            stdout=sys.stderr,
        )
        return work / "certificate_server.exe"
    output = work / "certificate_server"
    subprocess.run(
        [
            "clang++",
            "-std=c++17",
            "-O2",
            f"-I{bssl.resolve() / 'include'}",
            str(source),
            str(bssl.resolve() / "lib/libssl.a"),
            str(bssl.resolve() / "lib/libcrypto.a"),
            "-o",
            str(output),
        ],
        cwd=work,
        check=True,
        timeout=60,
        stdout=sys.stderr,
    )
    return output


def encode(body):
    script = "process.stdout.write(require('node:zlib').brotliCompressSync(require('node:fs').readFileSync(0)))"
    return subprocess.check_output(["node", "-e", script], input=body, timeout=5)


def client(url, transport):
    from pyv8c import Browser, NativeError

    with Browser(transport=transport) as browser:
        page = browser.new_page()
        try:
            response = page.request(url, timeout=4)
        except NativeError as exc:
            return {"error": str(exc)}
        assert response.status == 200 and response.body == b"ok"
        return {"status": response.status}


def run(python, server, transport, payload):
    command = [server]
    if payload is not None:
        (server.parent / "body.br").write_bytes(payload)
        command.append("body.br")
    with subprocess.Popen(command, cwd=server.parent, text=True, stdout=subprocess.PIPE) as proc:
        try:
            port = int(proc.stdout.readline())
            result = subprocess.check_output(
                [python, "-I", Path(__file__).resolve(), "--client"],
                input=json.dumps([f"https://127.0.0.1:{port}/", transport]),
                text=True,
                timeout=15,
            )
            report, _ = proc.communicate(timeout=5)
            if proc.returncode:
                raise RuntimeError(f"Certificate server exited with {proc.returncode}")
            return {"server": json.loads(report), "client": json.loads(result)}
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()


def probe(work, python, bssl):
    from fixture import certificate

    server = build_server(work, bssl)
    cert, _ = certificate(work)
    ca = cert.read_text(encoding="ascii")
    der = ssl.PEM_cert_to_DER_cert(ca)
    # RFC 8446 section 4.4.2: empty request context, one certificate, no extensions.
    entry = len(der).to_bytes(3) + der + bytes(2)
    body = bytes(1) + len(entry).to_bytes(3) + entry
    (work / "body.bin").write_bytes(body)
    valid = encode(body)
    explicit = {"tls": {"ca_pem": ca, "certificate_compression": ["brotli"]}}
    preset = {"tls_profile": "chrome154", "tls": {"ca_pem": ca}}
    clear = {"tls_profile": "chrome154", "tls": {"ca_pem": ca, "certificate_compression": []}}
    cases, failures = {}, []
    for name, options, payload, compressed, accepted in (
        ("explicit", explicit, valid, True, True),
        ("chrome145", {**preset, "tls_profile": "chrome145"}, valid, True, True),
        ("chrome154", preset, valid, True, True),
        ("cleared", clear, valid, False, True),
        ("server_fallback", explicit, None, False, True),
        ("corrupt", explicit, valid[:-1], True, False),
        ("too_short", explicit, encode(body[:-1]), True, False),
        ("too_long", explicit, encode(body + bytes(1)), True, False),
    ):
        item = run(python, server, options, payload)
        sent = item["server"]
        # RFC 8879: CompressedCertificate (25), Brotli (2); ordinary Certificate (11).
        ok = sent["accepted"] is accepted and sent["message"] == (25 if compressed else 11)
        if compressed:
            ok &= sent["algorithm"] == 2 and sent["declared"] == len(body)
            ok &= sent["compressed"] == len(payload)
        if accepted:
            ok &= item["client"] == {"status": 200}
        else:
            # A timeout or unrelated connection failure isn't a TLS decode_error (50).
            ok &= sent["peer_alert"] == 50 and "error" in item["client"]
        if not ok:
            failures.append(name)
        cases[name] = item
    return {
        "tls": "1.3",
        "boringssl": bssl.name,
        "python": str(python),
        "cases": cases,
        "failures": failures,
        "passed": not failures,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--python", type=Path, required=True)
    parser.add_argument("--boringssl", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.boringssl is None:
        cache = Path(__file__).resolve().parents[2] / "build/runtime-ninja/python-target/boringssl"
        lib_name = "ssl.lib" if sys.platform == "win32" else "libssl.a"
        latest = max(cache.glob(f"*/lib/{lib_name}"), key=lambda p: p.stat().st_mtime, default=None)
        if latest is None:
            parser.error("--boringssl must point at an existing BoringSSL include/lib cache")
        args.boringssl = latest.parent.parent
    args.output.parent.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=args.output.parent) as tmp:
        report = probe(Path(tmp).resolve(), args.python.resolve(), args.boringssl)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report))
    if not report["passed"]:
        raise SystemExit(f"TLS certificate compression failed: {report['failures']}")


if __name__ == "__main__":
    if sys.argv[1:] == ["--client"]:
        print(json.dumps(client(*json.load(sys.stdin))))
    else:
        main()
