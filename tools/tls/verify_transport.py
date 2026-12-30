"""Run the installed wheel against a local TLS/HTTP2 fixture, without changing its venv."""

import argparse
import hashlib
import json
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def wait_for(read, expected):
    deadline = time.monotonic() + 2
    while True:
        value = read()
        if value == expected:
            return
        if time.monotonic() >= deadline:
            raise AssertionError((expected, value))


def verify_page(browser, origin, version):
    config = {"tls": {"min_version": version, "max_version": version}}
    with browser.new_profile(transport=config) as profile:
        ua = "pyv8c-transport-test"
        profile.web_api_overrides.configure({"Navigator.userAgent": ua})
        page = profile.new_page()
        assert page.goto(origin + "/page", timeout=4) == origin + "/page"
        assert page.evaluate("navigator.userAgent") == ua
        page.evaluate("""
            fetch('/info').then(r => r.json()).then(data => seen.fetch = data);
            const xhr = new XMLHttpRequest();
            xhr.open('GET', '/info');
            xhr.onload = () => seen.xhr = JSON.parse(xhr.responseText);
            xhr.send();
            const worker = new Worker('/worker.js');
            worker.onmessage = event => seen.worker = event.data;
            worker.postMessage('ready');
        """)
        expected = dict.fromkeys(("main", "fetch", "xhr", "worker"), ["TLSv" + version, "2.0", ua])
        wait_for(lambda: json.loads(page.evaluate("JSON.stringify(seen)", timeout=1)), expected)
        return expected


def verify_extensions(browser, observe, url):
    # Each response closes its TCP connection. Resumption requires a fresh handshake.
    selected = {"tls_profile": "extended"}
    with browser.new_profile(transport=selected) as profile:
        page = profile.new_page()
        first = observe(page, url)
        resumed = observe(page, url)
        with browser.new_profile(transport=selected) as isolated:
            fresh = observe(isolated.new_page(), url)
    assert first["version"] == "TLSv1.3" and first["negotiated_alpn"] == "http/1.1", first
    assert first["alpn"] == ["http/1.1", "h2"] and first["alps"] == ["h2"], first
    assert {5, 18, 35, 17613} <= set(first["extensions"]), first
    assert first["ech_aead"] == 1 and first["record_size_limit"] == 1200, first
    assert first["trust_anchors"] == ["0102", "abcd"] and first["server_padding"] == 0, first
    assert first["delegated_credentials"] == [0x0403] and first["psk_modes"] == [1], first
    assert not first["session_reused"] and not fresh["session_reused"], (first, fresh)
    assert resumed["session_reused"] and 41 in resumed["extensions"], resumed
    assert 35 not in resumed["extensions"], resumed

    def override(**settings):
        with browser.new_profile(transport={**selected, "tls": settings}) as profile:
            return observe(profile.new_page(), url)

    changed = override(
        alps_protocols=["http/1.1"],
        alps_use_new_codepoint=False,
        ech_grease="chacha20_poly1305",
        delegated_credentials=[],
        trust_anchors=[],
        server_padding=64,
        psk_dhe_ke=False,
        pre_shared_key=False,
        ocsp_stapling=False,
        signed_cert_timestamps=False,
    )
    assert 17513 in changed["extensions"] and changed["alps"] == ["http/1.1"], changed
    assert not {5, 18, 34, 45, 17613}.intersection(changed["extensions"]), changed
    assert changed["trust_anchors"] == [] and changed["server_padding"] == 64, changed
    assert changed["ech_aead"] == 3, changed
    ech = {}
    for policy in ("default", "nss_pre_3_127", "nss_3_127"):
        result = override(ech_grease=policy)
        assert result["version"] == "TLSv1.3" and result["ech_aead"] in (1, 3), result
        ech[policy] = result["ech_aead"]
    cleared = override(alpn_protocols=[], alps_protocols=[], trust_anchors=None, ech_grease=None)
    assert not {16, 17513, 17613, 0xCA34, 65037}.intersection(cleared["extensions"]), cleared
    assert cleared["negotiated_alpn"] is None, cleared
    capped = override(max_version="1.2", session_ticket=False, renegotiation=False)
    assert capped["version"] == "TLSv1.2", capped
    assert not {34, 35, 4832, 17613, 0xCA34, 65037, 65281}.intersection(capped["extensions"]), (
        capped
    )
    protocols = {}
    for protocol, http in (("http/1.1", "1.1"), ("h2", "2.0")):
        settings = {**selected, "tls": {"alpn_protocols": [protocol]}}
        with browser.new_profile(transport=settings) as profile:
            actual = observe(profile.new_page())
            assert actual["alpn"] == protocol and actual["http"] == http, actual
            protocols[protocol] = actual["http"]
    return dict(
        first=first,
        resumed=resumed,
        isolated=fresh,
        changed=changed,
        cleared=cleared,
        capped=capped,
        ech=ech,
        protocols=protocols,
    )


def verify_websockets(browser, cert, key, profiles_path, observe):
    """Exercise the JS Upgrade path and inspect TLS at the opposite end."""
    import threading

    from client_hello import HelloServer
    from fixture import STATE, Origin, Proxy, ProxyServer

    from pyv8c import Browser

    results = {}

    def exchange(page, name, *, host="127.0.0.1", reject=False, worker=False):
        url = f"wss://{host}:{server.server_port}/ws"
        script = """
            const events = [], socket = new WebSocket(URL_HERE, 'probe');
            socket.onopen = () => socket.send('ping');
            socket.onmessage = e => { events.push(socket.protocol, e.data); socket.close(1000); };
            socket.onerror = () => events.push('error');
            socket.onclose = e => done([...events, e.code, e.wasClean]);
        """.replace("URL_HERE", json.dumps(url))
        if worker:
            source = json.dumps("const done = data => postMessage(data);" + script)
            script = f"""
                const worker = new Worker(URL.createObjectURL(new Blob([{source}],
                    {{type: 'text/javascript'}})));
                worker.onmessage = e => done(e.data);
            """
        count = len(server.offers)
        page.evaluate("let result = null; const done = data => result = data;" + script)
        page.wait_for("result !== null", timeout=7)
        result = page.evaluate_json("result")
        if reject:
            assert result == ["error", 1006, False], (name, result)
            results[name] = {"events": result, "offers": len(server.offers) - count}
            return
        assert result == ["probe", "ping", 1000, True], (name, result)
        assert len(server.offers) == count + 1, name
        handshake = server.handshakes[-1]
        assert handshake["complete"], handshake
        offer = handshake["client_hello"]
        expected = None if name == "no_alpn" else "http/1.1"
        assert handshake["negotiated_alpn"] == expected, handshake
        assert offer.get("alpn") == ([expected] if expected else None), offer
        assert offer.get("alps") == (["http/1.1"] if name == "alps1" else None), offer
        assert handshake["version"] == ("TLSv1.2" if name == "tls12" else "TLSv1.3")
        results[name] = handshake

    with HelloServer(cert, key) as server:
        server.RequestHandlerClass = Origin
        server.context.set_alpn_protocols(["h2", "http/1.1"])
        for name in ("chrome145", "chrome154", "chrome159"):
            with browser.new_profile(transport={"tls_profile": name}) as profile:
                page = profile.new_page()
                exchange(page, name)
                assert observe(page)["alpn"] == "h2"
        for name, tls in (
            ("no_alpn", {"alpn_protocols": []}),
            ("alps1", {"alps_protocols": ["http/1.1"]}),
            ("tls12", {"max_version": "1.2"}),
            ("h2_only", {"alpn_protocols": ["h2"]}),
            ("untrusted", {"ca_pem": None}),
        ):
            with browser.new_profile(transport={"tls_profile": "chrome154", "tls": tls}) as profile:
                page = profile.new_page()
                exchange(page, name, reject=name in ("h2_only", "untrusted"))
                if name == "h2_only":
                    assert observe(page)["alpn"] == "h2"
        assert results["h2_only"]["offers"] == 0
        assert results["untrusted"]["offers"] == 1
        with ProxyServer(("127.0.0.1", 0), Proxy) as proxy:
            proxy.require_auth = False
            proxy.allowed_ports = {server.server_port}
            thread = threading.Thread(target=proxy.serve_forever, args=(0.05,))
            thread.start()
            try:
                route = f"http://127.0.0.1:{proxy.server_address[1]}"
                with browser.new_profile(transport={"proxy": route}) as profile:
                    exchange(profile.new_page(), "proxy")
                assert {
                    "kind": "proxy",
                    "method": "CONNECT",
                    "target": f"127.0.0.1:{server.server_port}",
                } in STATE.events
            finally:
                proxy.shutdown()
                thread.join()
        with browser.new_profile() as profile:
            exchange(profile.new_page(), "wrong_host", host="localhost", reject=True)
        assert results["wrong_host"]["offers"] == 1
        if profiles_path:
            with Browser(
                tls_profiles_path=profiles_path, transport={"tls_profile": "local_fixture"}
            ) as custom:
                exchange(custom.new_page(), "custom", worker=True)
    return results


def probe(ca, cert_path, key_path, port, limited, proxy, secure, stalled, profiles_path=None):
    from pyv8c import Browser, NativeError

    origin = f"https://127.0.0.1:{port}"
    old = f"https://127.0.0.1:{limited}"

    def observe(page, url=origin):
        response = page.request(url, timeout=4)
        assert response.status == 200, response
        return json.loads(response.body)

    def rejected(page, url, *, timed_out=False):
        start = time.monotonic()
        try:
            page.request(url, timeout=4)
        except NativeError as error:
            if timed_out:
                assert "timed out" in str(error), error
            return round((time.monotonic() - start) * 1000)
        raise AssertionError(f"Request unexpectedly succeeded: {url}")

    observed = []
    with Browser(transport={"tls": {"ca_pem": ca}}) as browser:
        for version in ("1.2", "1.3"):
            config = {"tls": {"min_version": version, "max_version": version}}
            with browser.new_profile(transport=config) as profile:
                first = observe(profile.new_page())
                second = observe(profile.new_page())
                with browser.new_profile(transport=config) as other:
                    third = observe(other.new_page())
            for item in (first, second, third):
                assert item["http"] == "2.0" and item["alpn"] == "h2", item
                assert item["tls"] == "TLSv" + version and item["gzip"] is True, item
            ids = [r["id"] for r in (first, second, third)]
            assert ids[0] == ids[1] and ids[2] not in ids[:2], ids
            observed.append({**first, "connections": ids})

        direct = browser.new_page()
        assert observe(direct, old)["tls"] == "TLSv1.2"
        presets = {}
        for name in ("chrome145", "chrome154"):
            with browser.new_profile(transport={"tls_profile": name}) as profile:
                page = profile.new_page()
                handshakes = [observe(page, url) for url in (origin, old)]
                assert [entry["tls"] for entry in handshakes] == ["TLSv1.3", "TLSv1.2"]
                assert all(entry["alpn"] == "h2" and entry["gzip"] for entry in handshakes)
                presets[name] = handshakes
        with browser.new_profile(transport={"tls": {"ca_pem": None}}) as cleared:
            rejected(cleared.new_page(), origin)
        suite = "TLS_AES_128_GCM_SHA256"
        with browser.new_profile(transport={"tls": {"cipher_suites": {"tls13": [suite]}}}) as tls13:
            page = tls13.new_page()
            independent = observe(page)
            assert independent["tls"] == "TLSv1.3" and independent["cipher"] == suite, independent
            assert observe(page, old)["tls"] == "TLSv1.2"
        with browser.new_profile(transport={"tls": {"min_version": "1.3"}}) as strict:
            rejected(strict.new_page(), old)
        with browser.new_profile(transport={"proxy": f"http://127.0.0.1:{proxy}"}) as via:
            page = via.new_page()
            marker = page.request(f"http://127.0.0.1:{port}/marker", timeout=4)
            assert marker.status == 200 and marker.body == b"proxy", marker
            assert observe(page)["http"] == "2.0"
            # The fixture routes both authorities to the very same socket address;
            # its certificate only covers 127.0.0.1, never localhost.
            rejected(page, f"https://localhost:{port}")
            tunnels = observe(direct, origin + "/tunnels")
            assert f"127.0.0.1:{port}" in tunnels and f"localhost:{port}" in tunnels, tunnels

        with browser.new_profile(transport={"proxy": f"https://127.0.0.1:{secure}"}) as via:
            assert observe(via.new_page())["http"] == "2.0"
            assert observe(direct, origin + "/tunnels").count(f"127.0.0.1:{port}") == 2

        with browser.new_profile(transport={"connect_timeout_ms": 200}) as timed:
            elapsed = rejected(timed.new_page(), f"https://127.0.0.1:{stalled}", timed_out=True)
            assert 150 <= elapsed < 3000, elapsed
            connect_ms = elapsed

        with browser.new_profile(transport={"read_timeout_ms": 200}) as timed:
            page = timed.new_page()
            delays = {}
            for phase in ("headers", "body"):
                elapsed = rejected(page, origin + "/stall-" + phase, timed_out=True)
                assert 150 <= elapsed < 3000, (phase, elapsed)
                delays[phase] = elapsed
                observe(page)
            assert page.request(origin + "/drip", timeout=4).body == b"0123456789"
            try:
                page.request(origin + "/drip", timeout=0.25)
            except TimeoutError:
                pass  # Frame progress must not restart the caller's absolute deadline.
            else:
                raise AssertionError("Continuous reads bypassed the operation deadline")
            observe(page)
        seen = {v: verify_page(browser, origin, v) for v in ("1.2", "1.3")}

        def progress():
            return json.loads(direct.request(origin + "/pending", timeout=1).body)

        with browser.new_profile() as profile:
            page = profile.new_page()
            for path in ("/cancel", "/close", "/profile-close"):
                if path == "/profile-close":
                    page = profile.new_page()
                pending = page.submit_request(origin + path, timeout=6)
                wait_for(lambda: progress().get(path), "started")
                if path == "/cancel":
                    pending.cancel()
                elif path == "/close":
                    page.close()
                else:
                    profile.close()
                try:
                    pending.result(timeout=1)
                except NativeError as error:
                    assert error.status == 4, error
                else:
                    raise AssertionError(f"Cancelled request completed: {path}")
                wait_for(lambda: progress().get(path), "disconnected")
            cancelled = progress()
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        from client_hello import HelloServer

        with HelloServer(cert_path, key_path) as hello:
            suites = {
                "tls12": ["ECDHE-RSA-AES128-GCM-SHA256"],
                "tls13": ["TLS_AES_128_GCM_SHA256", "TLS_CHACHA20_POLY1305_SHA256"],
            }
            config = {
                "tls": {
                    "min_version": "1.3",
                    "max_version": "1.3",
                    "ca_pem": ca,
                    "cipher_suites": suites,
                    "curves": ["P-256", "X25519"],
                    "sigalgs": ["rsa_pss_rsae_sha256", "ecdsa_secp256r1_sha256"],
                    "key_shares": ["P-256"],
                    "extension_order": [
                        "supported_groups",
                        "signature_algorithms",
                        "application_layer_protocol_negotiation",
                    ],
                    "grease": False,
                }
            }
            with browser.new_profile(transport=config) as profile:
                hello_page = profile.new_page()
                hello_response = hello_page.request(hello.url, timeout=4)
                assert hello_response.status == 200
                captured = json.loads(hello_response.body)
            assert captured["cipher"] == [0x1301, 0x1303], captured
            assert captured["curves"] == [23, 29], captured
            assert captured["sigalgs"] == [0x0804, 0x0403], captured
            assert captured["key_shares"] == [23], captured
            assert captured["extensions"][:3] == [10, 13, 16], captured
            assert captured["version"] == "TLSv1.3", captured
            assert captured["negotiated_cipher"] in suites["tls13"], captured

            tls12_config = {
                "tls": {
                    "min_version": "1.2",
                    "max_version": "1.2",
                    "ca_pem": ca,
                    "cipher_suites": {
                        "tls12": ["ECDHE-RSA-AES128-GCM-SHA256"],
                        "tls13": [],
                    },
                    "curves": ["P-256", "X25519"],
                    "sigalgs": ["rsa_pss_rsae_sha256", "ecdsa_secp256r1_sha256"],
                    "extension_order": [
                        "supported_groups",
                        "signature_algorithms",
                        "application_layer_protocol_negotiation",
                    ],
                    "grease": False,
                }
            }
            with browser.new_profile(transport=tls12_config) as profile:
                response = profile.new_page().request(hello.url, timeout=4)
                assert response.status == 200
                captured12 = json.loads(response.body)
            assert captured12["cipher"] == [0xC02F], captured12
            assert captured12["curves"] == [23, 29], captured12
            assert captured12["sigalgs"] == [0x0804, 0x0403], captured12
            assert captured12["extensions"][:3] == [10, 13, 16], captured12
            assert captured12["version"] == "TLSv1.2", captured12
            assert captured12["negotiated_cipher"] == suites["tls12"][0], captured12
            client_hello = {"tls13": captured, "tls12": captured12}
            # RFC 8701 values are generated per connection. Check the two
            # independent controls without depending on a particular value.
            reserved = set(range(0x0A0A, 0x10000, 0x1010))
            for general, signatures in ((False, True), (True, False)):
                settings = {"grease": general, "grease_sigalgs": signatures}
                with browser.new_profile(transport={"tls": settings}) as profile:
                    result = observe(profile.new_page(), hello.url)
                assert bool(reserved.intersection(result["cipher"])) is general, result
                assert bool(reserved.intersection(result["sigalgs"])) is signatures, result
                client_hello["general_only" if general else "signatures_only"] = result
            custom = None
            if profiles_path is not None:
                with Browser(tls_profiles_path=profiles_path) as custom_browser:
                    with custom_browser.new_profile(
                        transport={"tls_profile": "local_fixture"}
                    ) as profile:
                        response = profile.new_page().request(hello.url, timeout=4)
                        assert response.status == 200
                        custom = json.loads(response.body)
                    client_hello["extended"] = verify_extensions(custom_browser, observe, hello.url)
                    # IDs alone cannot authorize the fixture. A replacement root store
                    # preserves IDs only when the preset declares them independently.
                    choice = {"tls_profile": "user_choice"}
                    with custom_browser.new_profile(transport=choice) as untrusted:
                        rejected(untrusted.new_page(), hello.url)
                    for name, ids in [("user_choice", ["bb", "0102"]), ("bound", None)]:
                        patch = {"tls_profile": name, "tls": {"ca_pem": ca}}
                        with custom_browser.new_profile(transport=patch) as profile:
                            offer = observe(profile.new_page(), hello.url)
                            assert offer.get("trust_anchors") == ids, offer
                            assert offer["cipher"] == [0x1301, 0xC030, 0xC02F], offer
                            assert offer["negotiated_cipher"] == "TLS_AES_128_GCM_SHA256"
                            client_hello[name] = offer
                    patch = {**choice, "tls": {"ca_pem": ca, "max_version": "1.2"}}
                    with custom_browser.new_profile(transport=patch) as profile:
                        offer = observe(profile.new_page(), hello.url)
                        assert offer["cipher"] == [0xC030, 0xC02F], offer
                        assert offer["version"] == "TLSv1.2" and "trust_anchors" not in offer
                        client_hello["user_choice_12"] = offer
                assert custom["cipher"] == [0x1301, 0x1303], custom
                assert custom["curves"] == [23, 29], custom
                assert custom["sigalgs"] == [0x0804, 0x0403], custom
                assert custom["key_shares"] == [23], custom
                assert custom["version"] == "TLSv1.3", custom
        wss = verify_websockets(browser, cert_path, key_path, profiles_path, observe)
        if custom:
            for field in ("cipher", "curves", "sigalgs", "key_shares"):
                assert wss["custom"]["client_hello"][field] == custom[field], field
    with Browser() as browser:
        rejected(browser.new_page(), origin)
    return {
        "python": sys.version.split()[0],
        "protocols": observed,
        "presets": presets,
        "tls13_independent": independent,
        "read_progress": {"drip": "complete", "deadline": "expired"},
        "rejected": ["incompatible_tls", "wrong_hostname", "untrusted_certificate"],
        "proxy": {"http": "absolute-form", "connect": tunnels},
        "read_ms": delays,
        "connect_ms": connect_ms,
        "page": seen,
        "pending": cancelled,
        "client_hello": client_hello,
        "custom_profile_client_hello": custom,
        "wss": wss,
        "passed": True,
    }


def main():
    # Only the driver needs cryptography, never the wheel's clean interpreter.
    from fixture import certificate

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--python", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    script = Path(__file__).resolve()
    with tempfile.TemporaryDirectory() as work:
        cert, key = certificate(Path(work))
        profiles = Path(work) / "tls_profiles.json"
        choice = {
            "metadata": {"browser": "Fixture", "version": "3"},
            "tls": {
                "cipher_suites": {
                    "tls12": [
                        "TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384",
                        "ECDHE-RSA-AES128-GCM-SHA256",
                    ],
                    "tls13": ["TLS_AES_128_GCM_SHA256"],
                },
                "trust_anchors": ["bb", "0102"],
                "grease": False,
            },
        }
        profiles.write_text(
            json.dumps(
                {
                    "schema_version": 1,
                    "profiles": {
                        "user_choice": choice,
                        "bound": {**choice, "trust_anchors_scope": "profile_roots"},
                        "extended": {
                            "metadata": {"browser": "Fixture", "version": "2"},
                            "tls": {
                                "ca_pem": cert.read_text(),
                                "alpn_protocols": ["http/1.1", "h2"],
                                "alps_protocols": ["h2"],
                                "alps_use_new_codepoint": True,
                                "session_ticket": True,
                                "ech_grease": "aes_128_gcm",
                                "ocsp_stapling": True,
                                "signed_cert_timestamps": True,
                                "record_size_limit": 1200,
                                "pre_shared_key": True,
                                "psk_dhe_ke": True,
                                "psk_skip_session_ticket": True,
                                "renegotiation": True,
                                "delegated_credentials": ["ecdsa_secp256r1_sha256"],
                                "trust_anchors": ["0102", "ABCD"],
                                "server_padding": 0,
                            },
                        },
                        "local_fixture": {
                            "metadata": {"browser": "Fixture", "version": "1"},
                            "tls": {
                                "ca_pem": cert.read_text(),
                                "min_version": "1.3",
                                "max_version": "1.3",
                                "cipher_suites": {
                                    "tls12": ["ECDHE-RSA-AES128-GCM-SHA256"],
                                    "tls13": [
                                        "TLS_AES_128_GCM_SHA256",
                                        "TLS_CHACHA20_POLY1305_SHA256",
                                    ],
                                },
                                "curves": ["P-256", "X25519"],
                                "sigalgs": [
                                    "rsa_pss_rsae_sha256",
                                    "ecdsa_secp256r1_sha256",
                                ],
                                "key_shares": ["P-256"],
                                "extension_order": [
                                    "supported_groups",
                                    "signature_algorithms",
                                    "application_layer_protocol_negotiation",
                                ],
                                "grease": False,
                            },
                        },
                    },
                }
            ),
            encoding="utf-8",
        )
        with subprocess.Popen(
            ["node", script.with_name("transport.cjs"), cert, key],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        ) as server:
            try:
                ports = json.loads(server.stdout.readline())
                child = subprocess.run(
                    [args.python, "-I", script, "--client"],
                    input=json.dumps(
                        {
                            "ca": cert.read_text(),
                            "cert_path": str(cert),
                            "key_path": str(key),
                            "profiles_path": str(profiles),
                            **ports,
                        }
                    ),
                    stdout=subprocess.PIPE,
                    text=True,
                    timeout=60,
                    check=True,
                )
                report = json.loads(child.stdout)
                report["fixture_sha256"] = hashlib.sha256(
                    script.with_name("transport.cjs").read_bytes()
                ).hexdigest()
            finally:
                server.stdin.close()
                try:
                    server.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait()
                    raise
            if server.returncode:
                raise RuntimeError(f"TLS fixture exited with {server.returncode}")
    if args.output:
        args.output.parent.mkdir(exist_ok=True, parents=True)
        args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report))


if __name__ == "__main__":
    if sys.argv[1:] == ["--client"]:
        print(json.dumps(probe(**json.load(sys.stdin))))
    else:
        main()
