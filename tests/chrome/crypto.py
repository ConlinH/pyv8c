"""Full SubtleCrypto and CryptoKey behavioral parity against Chrome."""

from __future__ import annotations

from .page import PageHandler, run_probe

SCRIPT = r"""(async () => {
  const s = crypto.subtle;
  const enc = new TextEncoder();
  const hex = buf => [...new Uint8Array(buf)].map(b => b.toString(16).padStart(2, "0")).join("");
  const fromHex = h => new Uint8Array(h.match(/../g).map(x => parseInt(x, 16)));
  const errOf = async fn => {
    try {
      await fn();
      return { ok: true };
    } catch (e) {
      return { ok: false, ctor: e?.constructor?.name ?? typeof e, name: e?.name ?? "" };
    }
  };
  const keyMeta = k => ({
    type: k.type,
    extractable: k.extractable,
    usages: [...k.usages],
    alg: k.algorithm.publicExponent
      ? { ...k.algorithm, publicExponent: hex(k.algorithm.publicExponent) }
      : k.algorithm,
  });

  const out = {};

  out.props = {
    subtle: Object.getOwnPropertyNames(SubtleCrypto.prototype).sort(),
    cryptoKey: Object.getOwnPropertyNames(CryptoKey.prototype).sort(),
    sameSubtle: crypto.subtle === crypto.subtle,
    uuidRe: /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(crypto.randomUUID()),
    grvLen: crypto.getRandomValues(new Uint8Array(16)).length,
    grvErrBig: await errOf(() => crypto.getRandomValues(new Uint8Array(65537))),
    grvErrFloat: await errOf(() => crypto.getRandomValues(new Float32Array(2))),
  };

  out.digest = {
    sha1: hex(await s.digest("SHA-1", enc.encode("abc"))),
    sha256: hex(await s.digest({ name: "sha-256" }, enc.encode("abc"))),
    sha384: hex(await s.digest("SHA-384", enc.encode("abc"))),
    sha512: hex(await s.digest("SHA-512", enc.encode("abc"))),
    badAlg: await errOf(() => s.digest("MD5", enc.encode("abc"))),
  };

  // AES-GCM / CBC / CTR / KW
  const gcmKey = await s.generateKey({ name: "AES-GCM", length: 256 }, true, ["encrypt", "decrypt"]);
  const gcmKey2 = await s.importKey("raw", new Uint8Array(16), "AES-GCM", true, ["decrypt", "encrypt"]);
  const gcmIv12 = new Uint8Array(12); gcmIv12[11] = 1;
  const gcmIv16 = new Uint8Array(16); gcmIv16[15] = 7;
  const gcmAad = enc.encode("aad-data");
  const gcmPt = enc.encode("hello subtle gcm");
  const gcmCt = await s.encrypt({ name: "AES-GCM", iv: gcmIv12, additionalData: gcmAad, tagLength: 96 }, gcmKey, gcmPt);
  const gcmRt = await s.decrypt({ name: "AES-GCM", iv: gcmIv12, additionalData: gcmAad, tagLength: 96 }, gcmKey, gcmCt);
  const gcmCt16 = await s.encrypt({ name: "AES-GCM", iv: gcmIv16, tagLength: 32 }, gcmKey2, enc.encode("x"));
  const gcmRt16 = await s.decrypt({ name: "AES-GCM", iv: gcmIv16, tagLength: 32 }, gcmKey2, gcmCt16);
  const gcmBadTag = new Uint8Array(gcmCt); gcmBadTag[gcmBadTag.length - 1] ^= 1;
  const gcmJwk = await s.exportKey("jwk", gcmKey);
  const gcmJwk128 = await s.exportKey("jwk", gcmKey2);

  out.aesGcm = {
    meta: keyMeta(gcmKey),
    usageOrder: gcmKey2.usages,
    algSame: gcmKey.algorithm === gcmKey.algorithm,
    algFrozen: Object.isFrozen(gcmKey.algorithm),
    usagesSame: gcmKey.usages === gcmKey.usages,
    usagesFrozen: Object.isFrozen(gcmKey.usages),
    rt: new TextDecoder().decode(gcmRt),
    rt16: new TextDecoder().decode(gcmRt16),
    ct16Len: gcmCt16.byteLength,
    jwkAlg: [gcmJwk.alg, gcmJwk.kty, gcmJwk128.alg],
    err192: await errOf(() => s.generateKey({ name: "AES-GCM", length: 192 }, true, ["encrypt"])),
    errEmptyIv: await errOf(() => s.encrypt({ name: "AES-GCM", iv: new Uint8Array(0) }, gcmKey, gcmPt)),
    errTag48: await errOf(() => s.encrypt({ name: "AES-GCM", iv: gcmIv12, tagLength: 48 }, gcmKey, gcmPt)),
    errBadTag: await errOf(() => s.decrypt({ name: "AES-GCM", iv: gcmIv12, additionalData: gcmAad, tagLength: 96 }, gcmKey, gcmBadTag)),
  };

  const cbcKey = await s.importKey("raw", new Uint8Array(16), "AES-CBC", true, ["encrypt", "decrypt"]);
  const cbcIv = new Uint8Array(16);
  const cbcEmptyCt = await s.encrypt({ name: "AES-CBC", iv: cbcIv }, cbcKey, new Uint8Array(0));
  const cbcEmptyPt = await s.decrypt({ name: "AES-CBC", iv: cbcIv }, cbcKey, cbcEmptyCt);
  const cbcBadPad = new Uint8Array(cbcEmptyCt); cbcBadPad[15] ^= 1;
  out.aesCbc = {
    emptyLen: cbcEmptyCt.byteLength,
    emptyRt: cbcEmptyPt.byteLength,
    jwkAlg: (await s.exportKey("jwk", cbcKey)).alg,
    errBadIv: await errOf(() => s.encrypt({ name: "AES-CBC", iv: new Uint8Array(12) }, cbcKey, new Uint8Array(1))),
    errBadPad: await errOf(() => s.decrypt({ name: "AES-CBC", iv: cbcIv }, cbcKey, cbcBadPad)),
  };

  const ctrKey = await s.importKey("raw", new Uint8Array(16), "AES-CTR", true, ["encrypt", "decrypt"]);
  const ctrCounter = new Uint8Array(16); ctrCounter[15] = 0xff;
  const ctrWrapCt = await s.encrypt({ name: "AES-CTR", counter: ctrCounter, length: 8 }, ctrKey, new Uint8Array(32));
  out.aesCtr = {
    wrapHex: hex(ctrWrapCt),
    jwkAlg: (await s.exportKey("jwk", ctrKey)).alg,
    errLen0: await errOf(() => s.encrypt({ name: "AES-CTR", counter: new Uint8Array(16), length: 0 }, ctrKey, new Uint8Array(1))),
    errLen129: await errOf(() => s.encrypt({ name: "AES-CTR", counter: new Uint8Array(16), length: 129 }, ctrKey, new Uint8Array(1))),
    errCtr12: await errOf(() => s.encrypt({ name: "AES-CTR", counter: new Uint8Array(12), length: 64 }, ctrKey, new Uint8Array(1))),
    errOverflow: await errOf(() => s.encrypt({ name: "AES-CTR", counter: new Uint8Array(16), length: 1 }, ctrKey, new Uint8Array(33))),
  };

  const kwKey = await s.importKey("raw", new Uint8Array(16), "AES-KW", true, ["wrapKey", "unwrapKey"]);
  const kwTarget = await s.importKey("raw", new Uint8Array(16).fill(0x42), "AES-GCM", true, ["encrypt", "decrypt"]);
  const wrappedRaw = await s.wrapKey("raw", kwTarget, kwKey, "AES-KW");
  const unwrappedRaw = await s.unwrapKey("raw", wrappedRaw, kwKey, "AES-KW", "AES-GCM", true, ["encrypt"]);
  const kwOdd = await s.importKey("raw", new Uint8Array(20), { name: "HMAC", hash: "SHA-256" }, true, ["sign"]);
  out.aesKw = {
    wrappedLen: wrappedRaw.byteLength,
    unwrappedHex: hex(await s.exportKey("raw", unwrappedRaw)),
    jwkAlg: (await s.exportKey("jwk", kwKey)).alg,
    errSmall15: await errOf(() => s.wrapKey("raw", kwTarget, kwKey, "AES-KW").then(() => s.unwrapKey("raw", new Uint8Array(15), kwKey, "AES-KW", "AES-GCM", true, ["encrypt"]))),
    errNonMult8: await errOf(() => s.wrapKey("raw", kwOdd, kwKey, "AES-KW")),
    errWrapJwk: await errOf(() => s.wrapKey("jwk", kwTarget, kwKey, "AES-KW")),
  };

  // HMAC, PBKDF2, HKDF
  const hmacGen = await s.generateKey({ name: "HMAC", hash: "SHA-256" }, true, ["sign", "verify"]);
  const hmac1 = await s.importKey("raw", enc.encode("key"), { name: "HMAC", hash: "SHA-1" }, true, ["sign"]);
  const hmacSig = await s.sign("HMAC", hmacGen, enc.encode("msg"));
  out.hmac = {
    defLen: hmacGen.algorithm.length,
    jwkAlg: [(await s.exportKey("jwk", hmac1)).alg, (await s.exportKey("jwk", hmacGen)).alg],
    verifyOk: await s.verify("HMAC", hmacGen, hmacSig, enc.encode("msg")),
    verifyBad: await s.verify("HMAC", hmacGen, hmacSig, enc.encode("msg!")),
  };

  const pbkdfKey = await s.importKey("raw", enc.encode("password"), "PBKDF2", false, ["deriveBits", "deriveKey"]);
  const pbkdfBits = await s.deriveBits(
    { name: "PBKDF2", hash: "SHA-256", salt: enc.encode("salt"), iterations: 1000 },
    pbkdfKey,
    256,
  );
  const pbkdfEmpty = await s.deriveBits(
    { name: "PBKDF2", hash: "SHA-256", salt: enc.encode("salt"), iterations: 1 },
    pbkdfKey,
    0,
  );
  out.pbkdf2 = {
    vec: hex(pbkdfBits),
    emptyHex: hex(pbkdfEmpty),
    errExtract: await errOf(() => s.importKey("raw", enc.encode("pw"), "PBKDF2", true, ["deriveBits"])),
    errIter0: await errOf(() => s.deriveBits({ name: "PBKDF2", hash: "SHA-256", salt: new Uint8Array(1), iterations: 0 }, pbkdfKey, 128)),
    errNullLen: await errOf(() => s.deriveBits({ name: "PBKDF2", hash: "SHA-256", salt: new Uint8Array(1), iterations: 1 }, pbkdfKey, null)),
    errLen12: await errOf(() => s.deriveBits({ name: "PBKDF2", hash: "SHA-256", salt: new Uint8Array(1), iterations: 1 }, pbkdfKey, 12)),
  };

  const hkdfIkm = fromHex("0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b");
  const hkdfKey = await s.importKey("raw", hkdfIkm, "HKDF", false, ["deriveBits", "deriveKey"]);
  const hkdfBits = await s.deriveBits(
    {
      name: "HKDF",
      hash: "SHA-256",
      salt: fromHex("000102030405060708090a0b0c"),
      info: fromHex("f0f1f2f3f4f5f6f7f8f9"),
    },
    hkdfKey,
    42 * 8,
  );
  out.hkdf = {
    tc1: hex(hkdfBits),
    errExtract: await errOf(() => s.importKey("raw", hkdfIkm, "HKDF", true, ["deriveBits"])),
    errNullLen: await errOf(() => s.deriveBits({ name: "HKDF", hash: "SHA-256", salt: new Uint8Array(1), info: new Uint8Array(1) }, hkdfKey, null)),
  };

  // ECDSA, ECDH, Ed25519, X25519
  out.ec = {};
  for (const curve of ["P-256", "P-384", "P-521"]) {
    const pair = await s.generateKey({ name: "ECDSA", namedCurve: curve }, false, ["sign", "verify"]);
    const raw = await s.exportKey("raw", pair.publicKey);
    const spki = await s.exportKey("spki", pair.publicKey);
    const sig = await s.sign({ name: "ECDSA", hash: "SHA-256" }, pair.privateKey, enc.encode("ec"));
    const sig1 = await s.sign({ name: "ECDSA", hash: "SHA-1" }, pair.privateKey, enc.encode("ec"));
    const ecdhPair = await s.generateKey({ name: "ECDH", namedCurve: curve }, true, ["deriveKey", "deriveBits"]);
    const pkcs8 = await s.exportKey("pkcs8", ecdhPair.privateKey);
    const bitsFull = await s.deriveBits({ name: "ECDH", public: ecdhPair.publicKey }, ecdhPair.privateKey, null);
    const bits13 = await s.deriveBits({ name: "ECDH", public: ecdhPair.publicKey }, ecdhPair.privateKey, 13);
    out.ec[curve] = {
      pubExt: pair.publicKey.extractable,
      privExt: pair.privateKey.extractable,
      ecdhPubUsages: ecdhPair.publicKey.usages,
      ecdhPrivUsages: ecdhPair.privateKey.usages,
      rawLen: raw.byteLength,
      spkiLen: spki.byteLength,
      pkcs8Len: pkcs8.byteLength,
      sigLen: sig.byteLength,
      verifyOk: await s.verify({ name: "ECDSA", hash: "SHA-256" }, pair.publicKey, sig, enc.encode("ec")),
      verifySha1: await s.verify({ name: "ECDSA", hash: "SHA-1" }, pair.publicKey, sig1, enc.encode("ec")),
      bitsFullLen: bitsFull.byteLength,
      bits13Low: new Uint8Array(bits13)[1] & 0x07,
      bits13Len: bits13.byteLength,
    };
  }

  const edPair = await s.generateKey("Ed25519", true, ["sign", "verify"]);
  const edSpki = new Uint8Array(await s.exportKey("spki", edPair.publicKey));
  const edPkcs8 = new Uint8Array(await s.exportKey("pkcs8", edPair.privateKey));
  const edJwk = await s.exportKey("jwk", edPair.publicKey);
  const edSig = await s.sign("Ed25519", edPair.privateKey, enc.encode("ed"));
  out.ed25519 = {
    pubExt: edPair.publicKey.extractable,
    spkiLen: edSpki.length,
    spkiPrefix: hex(edSpki.slice(0, 12)),
    pkcs8Len: edPkcs8.length,
    pkcs8Prefix: hex(edPkcs8.slice(0, 16)),
    jwk: { kty: edJwk.kty, crv: edJwk.crv, alg: edJwk.alg },
    verifyOk: await s.verify("Ed25519", edPair.publicKey, edSig, enc.encode("ed")),
  };

  const xPair = await s.generateKey("X25519", true, ["deriveKey", "deriveBits"]);
  const xSpki = new Uint8Array(await s.exportKey("spki", xPair.publicKey));
  const xPkcs8 = new Uint8Array(await s.exportKey("pkcs8", xPair.privateKey));
  const xJwk = await s.exportKey("jwk", xPair.publicKey);
  const xBits = await s.deriveBits({ name: "X25519", public: xPair.publicKey }, xPair.privateKey, null);
  out.x25519 = {
    pubUsages: xPair.publicKey.usages,
    privUsages: xPair.privateKey.usages,
    spkiLen: xSpki.length,
    spkiPrefix: hex(xSpki.slice(0, 12)),
    pkcs8Len: xPkcs8.length,
    pkcs8Prefix: hex(xPkcs8.slice(0, 16)),
    hasAlg: "alg" in xJwk,
    jwk: { kty: xJwk.kty, crv: xJwk.crv },
    bitsLen: xBits.byteLength,
  };

  // RSA (PKCS1-v1_5, PSS, OAEP)
  const exp = new Uint8Array([1, 0, 1]);
  const rsaP1 = await s.generateKey(
    { name: "RSASSA-PKCS1-v1_5", modulusLength: 2048, publicExponent: exp, hash: "SHA-256" },
    true,
    ["sign", "verify"],
  );
  const rsaP1Sig = await s.sign("RSASSA-PKCS1-v1_5", rsaP1.privateKey, enc.encode("rsa1"));
  const rsaPss = await s.generateKey(
    { name: "RSA-PSS", modulusLength: 2048, publicExponent: exp, hash: "SHA-256" },
    true,
    ["sign", "verify"],
  );
  const rsaPssSig = await s.sign({ name: "RSA-PSS", saltLength: 32 }, rsaPss.privateKey, enc.encode("pss"));
  const rsaOaep = await s.generateKey(
    { name: "RSA-OAEP", modulusLength: 2048, publicExponent: exp, hash: "SHA-256" },
    true,
    ["encrypt", "decrypt"],
  );
  const binLabel = new Uint8Array([0xff, 0x00, 0xfe, 0x80]);
  const rsaCt = await s.encrypt({ name: "RSA-OAEP", label: binLabel }, rsaOaep.publicKey, enc.encode("secret"));
  const rsaPt = await s.decrypt({ name: "RSA-OAEP", label: binLabel }, rsaOaep.privateKey, rsaCt);
  const rsaPubJwk = await s.exportKey("jwk", rsaOaep.publicKey);
  const rsaP1Jwk = await s.exportKey("jwk", rsaP1.publicKey);
  const rsaPssJwk = await s.exportKey("jwk", rsaPss.publicKey);
  out.rsa = {
    meta: keyMeta(rsaOaep.publicKey),
    expIsU8: rsaOaep.publicKey.algorithm.publicExponent instanceof Uint8Array,
    expSame: rsaOaep.publicKey.algorithm.publicExponent === rsaOaep.publicKey.algorithm.publicExponent,
    p1Ok: await s.verify("RSASSA-PKCS1-v1_5", rsaP1.publicKey, rsaP1Sig, enc.encode("rsa1")),
    pssOk: await s.verify({ name: "RSA-PSS", saltLength: 32 }, rsaPss.publicKey, rsaPssSig, enc.encode("pss")),
    oaepRt: new TextDecoder().decode(rsaPt),
    jwkAlgs: [rsaP1Jwk.alg, rsaPssJwk.alg, rsaPubJwk.alg],
    errExpBuf: await errOf(() => s.generateKey({ name: "RSA-OAEP", modulusLength: 2048, publicExponent: exp.buffer, hash: "SHA-256" }, true, ["encrypt"])),
    errExpU16: await errOf(() => s.generateKey({ name: "RSA-OAEP", modulusLength: 2048, publicExponent: new Uint16Array([1, 0, 1]), hash: "SHA-256" }, true, ["encrypt"])),
    errExp5: await errOf(() => s.generateKey({ name: "RSA-OAEP", modulusLength: 2048, publicExponent: new Uint8Array([5]), hash: "SHA-256" }, true, ["encrypt"])),
  };

  // Errors, structuredClone, Worker
  const nonExt = await s.generateKey({ name: "AES-GCM", length: 128 }, false, ["encrypt"]);
  const cloned = structuredClone(nonExt);
  out.errorsAndClone = {
    badFormat: await errOf(() => s.importKey("bogus", new Uint8Array(16), "AES-GCM", true, ["encrypt"])),
    emptyUsage: await errOf(() => s.generateKey({ name: "AES-GCM", length: 128 }, true, [])),
    badUsage: await errOf(() => s.generateKey({ name: "AES-GCM", length: 128 }, true, ["sign"])),
    exportNonExt: await errOf(() => s.exportKey("raw", nonExt)),
    wrongUsageOp: await errOf(() => s.decrypt({ name: "AES-GCM", iv: gcmIv12 }, nonExt, gcmCt)),
    cloneMeta: keyMeta(cloned),
    cloneExportErr: await errOf(() => s.exportKey("raw", cloned)),
  };

  out.worker = await new Promise(resolve => {
    const code = `
      onmessage = async e => {
        const key = e.data;
        const d = await crypto.subtle.digest("SHA-256", new TextEncoder().encode("abc"));
        const iv = new Uint8Array(12);
        const ct = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, key, new TextEncoder().encode("w"));
        const pt = await crypto.subtle.decrypt({ name: "AES-GCM", iv }, key, ct);
        postMessage({
          alg: key.algorithm,
          ext: key.extractable,
          usages: [...key.usages],
          rt: new TextDecoder().decode(pt),
          shaLen: d.byteLength,
        });
      };
    `;
    const url = URL.createObjectURL(new Blob([code], { type: "text/javascript" }));
    const w = new Worker(url);
    w.onmessage = e => { w.terminate(); URL.revokeObjectURL(url); resolve(e.data); };
    w.postMessage(gcmKey);
  });

  return out;
})()"""


def run(trial):
    return run_probe(trial, SCRIPT, PageHandler, timeout=45, attempts=180)
