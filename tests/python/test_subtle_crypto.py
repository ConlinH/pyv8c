"""Full SubtleCrypto and CryptoKey Python regressions (no Chrome dependency)."""

from __future__ import annotations

from pyv8c import Browser


def test_subtle_crypto_all_operations_and_vectors():
    with Browser() as browser:
        page = browser.new_page()
        page.evaluate(
            r"""window.__cryptoResult = null;
            (async () => {
              const s = crypto.subtle;
              const enc = new TextEncoder();
              const dec = new TextDecoder();
              const hex = b => [...new Uint8Array(b)].map(x => x.toString(16).padStart(2, "0")).join("");
              const fromHex = h => new Uint8Array(h.match(/../g).map(x => parseInt(x, 16)));
              const expectErr = async (fn, ctor, name) => {
                try {
                  await fn();
                  throw new Error(`expected ${ctor}/${name}`);
                } catch (e) {
                  if (e.constructor.name !== ctor || e.name !== name) {
                    throw new Error(`got ${e.constructor.name}/${e.name}, want ${ctor}/${name}: ${e.message}`);
                  }
                }
              };

              // Random & digest
              const r = crypto.getRandomValues(new Uint32Array(4));
              if (r.length !== 4) throw new Error("grv length");
              const uuid = crypto.randomUUID();
              if (!/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(uuid))
                throw new Error("uuid format");
              await expectErr(() => crypto.getRandomValues(new Uint8Array(65537)), "QuotaExceededError", "QuotaExceededError");
              const sha1 = hex(await s.digest("SHA-1", enc.encode("abc")));
              if (sha1 !== "a9993e364706816aba3e25717850c26c9cd0d89d") throw new Error("sha1");
              const sha256 = hex(await s.digest("SHA-256", enc.encode("abc")));
              if (sha256 !== "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
                throw new Error("sha256");

              // AES-GCM / CBC / CTR / KW
              const gcm = await s.generateKey({ name: "AES-GCM", length: 256 }, true, ["decrypt", "encrypt"]);
              if (gcm.usages.join(",") !== "encrypt,decrypt") throw new Error("usage order");
              if (gcm.algorithm === gcm.algorithm || Object.isFrozen(gcm.algorithm)) throw new Error("alg identity");
              if (gcm.usages === gcm.usages || Object.isFrozen(gcm.usages)) throw new Error("usages identity");
              const iv = new Uint8Array(12);
              const ct = await s.encrypt({ name: "AES-GCM", iv, additionalData: enc.encode("a"), tagLength: 128 }, gcm, enc.encode("hi"));
              if (dec.decode(await s.decrypt({ name: "AES-GCM", iv, additionalData: enc.encode("a"), tagLength: 128 }, gcm, ct)) !== "hi")
                throw new Error("gcm rt");
              const gcmJwk = await s.exportKey("jwk", gcm);
              const gcmImp = await s.importKey("jwk", gcmJwk, "AES-GCM", true, ["encrypt", "decrypt"]);
              if (dec.decode(await s.decrypt({ name: "AES-GCM", iv, additionalData: enc.encode("a") }, gcmImp, ct)) !== "hi")
                throw new Error("gcm jwk rt");
              await expectErr(() => s.generateKey({ name: "AES-GCM", length: 192 }, true, ["encrypt"]), "DOMException", "OperationError");

              const cbc = await s.importKey("raw", new Uint8Array(16), "AES-CBC", true, ["encrypt", "decrypt"]);
              const cbcCt = await s.encrypt({ name: "AES-CBC", iv: new Uint8Array(16) }, cbc, enc.encode("block"));
              if (dec.decode(await s.decrypt({ name: "AES-CBC", iv: new Uint8Array(16) }, cbc, cbcCt)) !== "block")
                throw new Error("cbc rt");

              const ctr = await s.importKey("raw", new Uint8Array(16), "AES-CTR", true, ["encrypt", "decrypt"]);
              const counter = new Uint8Array(16); counter[15] = 0xff;
              const ctrCt = await s.encrypt({ name: "AES-CTR", counter, length: 8 }, ctr, new Uint8Array(32));
              if (hex(ctrCt) !== "f70ddef93ba62588242a0e67d0d645e066e94bd4ef8a2c3b884cfa59ca342b2e")
                throw new Error("ctr wrap");
              await expectErr(() => s.encrypt({ name: "AES-CTR", counter: new Uint8Array(16), length: 1 }, ctr, new Uint8Array(33)), "DOMException", "DataError");

              const kw = await s.importKey("raw", new Uint8Array(16), "AES-KW", true, ["wrapKey", "unwrapKey"]);
              const wrapped = await s.wrapKey("raw", gcm, kw, "AES-KW");
              if (wrapped.byteLength !== 40) throw new Error("kw len");
              const unwrapped = await s.unwrapKey("raw", wrapped, kw, "AES-KW", "AES-GCM", true, ["encrypt", "decrypt"]);
              if (hex(await s.exportKey("raw", unwrapped)) !== hex(await s.exportKey("raw", gcm)))
                throw new Error("kw rt");

              // HMAC / PBKDF2 / HKDF
              const hmac = await s.generateKey({ name: "HMAC", hash: "SHA-256" }, true, ["sign", "verify"]);
              if (hmac.algorithm.length !== 512) throw new Error("hmac default len");
              const hsig = await s.sign("HMAC", hmac, enc.encode("m"));
              if (!(await s.verify("HMAC", hmac, hsig, enc.encode("m")))) throw new Error("hmac verify");

              const pb = await s.importKey("raw", enc.encode("password"), "PBKDF2", false, ["deriveBits", "deriveKey"]);
              const pbBits = hex(await s.deriveBits({ name: "PBKDF2", hash: "SHA-256", salt: enc.encode("salt"), iterations: 1000 }, pb, 256));
              if (pbBits !== "632c2812e46d4604102ba7618e9d6d7d2f8128f6266b4a03264d2a0460b7dcb3")
                throw new Error("pbkdf2 vec");
              const pbDerived = await s.deriveKey(
                { name: "PBKDF2", hash: "SHA-256", salt: enc.encode("salt"), iterations: 100 },
                pb,
                { name: "AES-GCM", length: 128 },
                true,
                ["encrypt"],
              );
              if (pbDerived.algorithm.length !== 128) throw new Error("pbkdf2 deriveKey");
              await expectErr(() => s.importKey("raw", enc.encode("pw"), "PBKDF2", true, ["deriveBits"]), "DOMException", "SyntaxError");

              const hk = await s.importKey("raw", fromHex("0b".repeat(22)), "HKDF", false, ["deriveBits"]);
              const hkBits = hex(await s.deriveBits({
                name: "HKDF",
                hash: "SHA-256",
                salt: fromHex("000102030405060708090a0b0c"),
                info: fromHex("f0f1f2f3f4f5f6f7f8f9"),
              }, hk, 42 * 8));
              if (hkBits !== "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865")
                throw new Error("hkdf vec");

              // ECDSA / ECDH / Ed25519 / X25519
              for (const curve of ["P-256", "P-384", "P-521"]) {
                const kp = await s.generateKey({ name: "ECDSA", namedCurve: curve }, false, ["sign", "verify"]);
                const sig = await s.sign({ name: "ECDSA", hash: "SHA-1" }, kp.privateKey, enc.encode("ec"));
                if (!(await s.verify({ name: "ECDSA", hash: "SHA-1" }, kp.publicKey, sig, enc.encode("ec"))))
                  throw new Error(`ecdsa ${curve} sha1`);
                const ep = await s.generateKey({ name: "ECDH", namedCurve: curve }, true, ["deriveBits"]);
                const bits = await s.deriveBits({ name: "ECDH", public: ep.publicKey }, ep.privateKey, 13);
                if (bits.byteLength !== 2 || (new Uint8Array(bits)[1] & 7) !== 0)
                  throw new Error(`ecdh ${curve} 13 bits`);
              }
              const ed = await s.generateKey("Ed25519", true, ["sign", "verify"]);
              const edSig = await s.sign("Ed25519", ed.privateKey, enc.encode("ed"));
              if (!(await s.verify("Ed25519", ed.publicKey, edSig, enc.encode("ed"))))
                throw new Error("ed25519 verify");
              const x = await s.generateKey("X25519", true, ["deriveBits"]);
              if ((await s.deriveBits({ name: "X25519", public: x.publicKey }, x.privateKey, null)).byteLength !== 32)
                throw new Error("x25519 deriveBits");

              // RSA
              const exp = new Uint8Array([1, 0, 1]);
              const rsa = await s.generateKey({ name: "RSA-OAEP", modulusLength: 2048, publicExponent: exp, hash: "SHA-256" }, true, ["encrypt", "decrypt"]);
              if (!(rsa.publicKey.algorithm.publicExponent instanceof Uint8Array)) throw new Error("rsa exp type");
              const binLabel = new Uint8Array([0xff, 0x00, 0xfe]);
              const rct = await s.encrypt({ name: "RSA-OAEP", label: binLabel }, rsa.publicKey, enc.encode("oaep"));
              if (dec.decode(await s.decrypt({ name: "RSA-OAEP", label: binLabel }, rsa.privateKey, rct)) !== "oaep")
                throw new Error("rsa oaep rt");
              await expectErr(() => s.generateKey({ name: "RSA-OAEP", modulusLength: 2048, publicExponent: exp.buffer, hash: "SHA-256" }, true, ["encrypt"]), "TypeError", "TypeError");
              await expectErr(() => s.importKey("bogus", new Uint8Array(16), "AES-GCM", true, ["encrypt"]), "TypeError", "TypeError");

              // Worker + structuredClone
              const nonExt = await s.generateKey({ name: "AES-GCM", length: 128 }, false, ["encrypt", "decrypt"]);
              const cloned = structuredClone(nonExt);
              if (cloned.extractable !== false) throw new Error("cloned extractable");
              await expectErr(() => s.exportKey("raw", cloned), "DOMException", "InvalidAccessError");
              const workerOk = await new Promise(resolve => {
                const url = URL.createObjectURL(new Blob([`
                  onmessage = async e => {
                    const k = e.data;
                    const iv = new Uint8Array(12);
                    const c = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, k, new TextEncoder().encode("wk"));
                    const p = await crypto.subtle.decrypt({ name: "AES-GCM", iv }, k, c);
                    postMessage(new TextDecoder().decode(p));
                  };
                `], { type: "text/javascript" }));
                const w = new Worker(url);
                w.onmessage = e => { w.terminate(); URL.revokeObjectURL(url); resolve(e.data); };
                w.postMessage(nonExt);
              });
              if (workerOk !== "wk") throw new Error("worker crypto");

              return "ok";
            })().then(v => { window.__cryptoResult = v; }, e => { window.__cryptoResult = "ERR:" + e; });"""
        )
        page.wait_for("window.__cryptoResult !== null", timeout=30)
        assert page.evaluate("window.__cryptoResult") == "ok"
