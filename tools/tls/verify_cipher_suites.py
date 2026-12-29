"""Probe every configurable cipher through JSON, ClientHello and loopback TLS."""

import argparse
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def probe(payload):
    from pyv8c import Browser

    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from client_hello import HelloServer

    inventory = payload["suites"]
    suites = [(version, suite) for version, names in inventory.items() for suite in names]
    results = []
    with Browser(tls_profiles_path=payload["profiles"]) as browser:
        capabilities = browser.transport_capabilities
        assert capabilities["cipher_suites"] == inventory

        for index, (version, suite) in enumerate(suites):
            profile_name = f"suite_{index}"
            key_type = "ecdsa" if suite.startswith("ECDHE-ECDSA-") else "rsa"
            cert = payload[key_type]["cert"]
            key = payload[key_type]["key"]
            settings = {f"{version}_cipher": suite, "dh_params": payload["dh_params"]}
            with HelloServer(cert, key, **settings) as server:
                request_error = None
                try:
                    with browser.new_profile(transport={"tls_profile": profile_name}) as profile:
                        response = profile.new_page().request(server.url, timeout=5)
                        assert response.status == 200, response.status
                except Exception as error:
                    request_error = f"{type(error).__name__}: {error}"
            handshake = server.handshakes[0] if server.handshakes else None
            offer = server.offers[0] if server.offers else None
            if offer is not None:
                assert offer["cipher"] == [server.cipher_ids[suite]], (suite, offer)

            if handshake and handshake["complete"]:
                assert handshake["cipher"] == suite, (suite, handshake)
                status = "handshake"
            elif offer is not None:
                status = (
                    "server_cipher_unavailable"
                    if not server.server_cipher_supported
                    else "clienthello_only"
                )
            else:
                status = "no_clienthello"
            results.append(
                {
                    "suite": suite,
                    "version": version,
                    "status": status,
                    "server_cipher_supported": server.server_cipher_supported,
                    "request_error": request_error,
                    "client_hello": offer,
                    "handshake": (
                        {"version": handshake["version"], "cipher": handshake["cipher"]}
                        if handshake and handshake["complete"]
                        else None
                    ),
                    "server_error": handshake.get("error") if handshake else None,
                }
            )
        ordering = verify_ordering(browser, payload, inventory["tls12"])
    counts = {}
    for result in results:
        counts[result["status"]] = counts.get(result["status"], 0) + 1
    return {
        "python": sys.version.split()[0],
        "backend_suites": len(suites),
        "counts": counts,
        "ordering": ordering,
        "results": results,
        "passed": len(results) == len(suites)
        and all(
            result["status"] == "handshake"
            or (
                result["status"] == "no_clienthello"
                and "PSK" in result["suite"]
                and "PSK" not in (result["client_hello"] or {}).get("cipher", [])
            )
            for result in results
        ),
    }


def verify_ordering(browser, payload, order):
    from client_hello import HelloServer

    from pyv8c import Browser

    results = {}

    def observe(owner, label, patch, names):
        with HelloServer(
            payload["rsa"]["cert"],
            payload["rsa"]["key"],
            tls12_cipher="ALL",
            dh_params=payload["dh_params"],
        ) as server:
            with owner.new_profile(transport={"tls_profile": "all_tls12", "tls": patch}) as profile:
                assert profile.transport["tls"]["cipher_suites"]["tls12"] == names
                response = profile.new_page().request(server.url, timeout=5)
                assert response.status == 200
                offered = json.loads(response.body)["cipher"]
            expected = [server.cipher_ids[name] for name in names if "PSK" not in name]
            assert offered == expected, (label, offered, expected)
            results[label] = offered

    reversed_order = list(reversed(order))
    observe(browser, "file", {}, order)
    observe(
        browser, "profile_reverse", {"cipher_suites": {"tls12": reversed_order}}, reversed_order
    )
    with Browser(
        tls_profiles_path=payload["profiles"],
        transport={"tls": {"cipher_suites": {"tls12": reversed_order}}},
    ) as explicit:
        observe(explicit, "browser_explicit", {}, reversed_order)
        observe(explicit, "profile_explicit", {"cipher_suites": {"tls12": order}}, order)
    return results


def suite_inventory():
    from pyv8c import Browser

    with Browser() as browser:
        return browser.transport_capabilities["cipher_suites"]


def main():
    from fixture import certificate

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--python", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--openssl", type=Path)
    args = parser.parse_args()
    script = Path(__file__).resolve()
    openssl = args.openssl or shutil.which("openssl")
    if not openssl and (git := shutil.which("git")):
        openssl = Path(git).resolve().parents[1] / "mingw64/bin/openssl.exe"
    if not openssl or not Path(openssl).is_file():
        parser.error("set --openssl to an OpenSSL executable")
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        dh_params = root / "dh.pem"
        subprocess.run(
            [
                str(openssl),
                "genpkey",
                "-genparam",
                "-algorithm",
                "DH",
                "-pkeyopt",
                "group:ffdhe2048",
                "-out",
                str(dh_params),
            ],
            check=True,
            timeout=10,
            capture_output=True,
        )
        rsa_cert, rsa_key = certificate(root / "rsa")
        ecdsa_cert, ecdsa_key = certificate(root / "ecdsa", key_type="ecdsa")
        listed = subprocess.run(
            [str(args.python.resolve()), "-I", str(script), "--list"],
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=30,
            check=True,
        )
        suites = json.loads(listed.stdout)
        entries = [(version, suite) for version, names in suites.items() for suite in names]
        profiles = {
            f"suite_{index}": {
                "metadata": {"browser": "TLS fixture", "version": "1"},
                "tls": {
                    "min_version": "1.2" if version == "tls12" else "1.3",
                    "max_version": "1.2" if version == "tls12" else "1.3",
                    "ca_pem": (
                        ecdsa_cert if suite.startswith("ECDHE-ECDSA-") else rsa_cert
                    ).read_text(encoding="ascii"),
                    "cipher_suites": {version: [suite]},
                    "grease": False,
                },
            }
            for index, (version, suite) in enumerate(entries)
        }
        profiles["all_tls12"] = {
            "metadata": {"browser": "TLS fixture", "version": "1"},
            "tls": {
                "min_version": "1.2",
                "max_version": "1.2",
                "ca_pem": rsa_cert.read_text(encoding="ascii"),
                "cipher_suites": {"tls12": suites["tls12"]},
                "grease": False,
            },
        }
        profiles_path = root / "tls_profiles.json"
        profiles_path.write_text(
            json.dumps({"schema_version": 1, "profiles": profiles}), encoding="utf-8"
        )
        child = subprocess.run(
            [str(args.python.resolve()), "-I", str(script), "--client"],
            input=json.dumps(
                {
                    "suites": suites,
                    "profiles": str(profiles_path),
                    "dh_params": str(dh_params),
                    "rsa": {"cert": str(rsa_cert), "key": str(rsa_key)},
                    "ecdsa": {"cert": str(ecdsa_cert), "key": str(ecdsa_key)},
                }
            ),
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=180,
            check=True,
        )
        report = json.loads(child.stdout)
    if args.output:
        args.output.parent.mkdir(exist_ok=True, parents=True)
        args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({key: value for key, value in report.items() if key != "results"}))
    if not report["passed"]:
        raise RuntimeError("Unexpected local cipher result; see the report")


if __name__ == "__main__":
    if sys.argv[1:] == ["--client"]:
        print(json.dumps(probe(json.load(sys.stdin))))
    elif sys.argv[1:] == ["--list"]:
        print(json.dumps(suite_inventory()))
    else:
        main()
