//! RSA WebCrypto algorithms: RSASSA-PKCS1-v1_5, RSA-PSS, RSA-OAEP (with binary labels).
use super::{
    CryptoError, CryptoKey, HashAlg, KeyMaterial, Result, digest,
    jwk::{JwkInput, b64u_decode, b64u_encode},
    usage,
};
use pkcs8::{DecodePrivateKey, EncodePrivateKey};
use rand_core::{OsRng, RngCore};
use rsa::{
    BigUint, Pkcs1v15Sign, Pss, RsaPrivateKey, RsaPublicKey,
    traits::{PrivateKeyParts, PublicKeyParts},
};
use sha1::Sha1;
use sha2::{Sha256, Sha384, Sha512};
use spki::{DecodePublicKey, EncodePublicKey};
use subtle::ConstantTimeEq;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RsaKind {
    Pkcs1v15,
    Pss,
    Oaep,
}

fn jwk_alg(kind: RsaKind, hash: HashAlg) -> &'static str {
    match (kind, hash) {
        (RsaKind::Pkcs1v15, HashAlg::Sha1) => "RS1",
        (RsaKind::Pkcs1v15, HashAlg::Sha256) => "RS256",
        (RsaKind::Pkcs1v15, HashAlg::Sha384) => "RS384",
        (RsaKind::Pkcs1v15, HashAlg::Sha512) => "RS512",
        (RsaKind::Pss, HashAlg::Sha1) => "PS1",
        (RsaKind::Pss, HashAlg::Sha256) => "PS256",
        (RsaKind::Pss, HashAlg::Sha384) => "PS384",
        (RsaKind::Pss, HashAlg::Sha512) => "PS512",
        (RsaKind::Oaep, HashAlg::Sha1) => "RSA-OAEP",
        (RsaKind::Oaep, HashAlg::Sha256) => "RSA-OAEP-256",
        (RsaKind::Oaep, HashAlg::Sha384) => "RSA-OAEP-384",
        (RsaKind::Oaep, HashAlg::Sha512) => "RSA-OAEP-512",
    }
}

fn rsa_hash_from_key(key: &CryptoKey) -> (RsaKind, HashAlg) {
    match &key.algorithm {
        super::KeyAlgorithm::RsaSsaPkcs1v15 { hash, .. } => (RsaKind::Pkcs1v15, *hash),
        super::KeyAlgorithm::RsaPss { hash, .. } => (RsaKind::Pss, *hash),
        super::KeyAlgorithm::RsaOaep { hash, .. } => (RsaKind::Oaep, *hash),
        _ => unreachable!("expected RSA key algorithm"),
    }
}

fn trim_leading_zeros(bytes: &[u8]) -> &[u8] {
    let idx = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    if idx == bytes.len() && !bytes.is_empty() {
        &bytes[bytes.len() - 1..]
    } else {
        &bytes[idx..]
    }
}

fn biguint_to_be_pad(v: &BigUint, width: usize) -> Vec<u8> {
    let raw = v.to_bytes_be();
    if raw.len() >= width {
        return raw;
    }
    let mut out = vec![0u8; width];
    out[width - raw.len()..].copy_from_slice(&raw);
    out
}

pub fn validate_rsa_params(modulus_length: u32, public_exponent: &[u8]) -> Result<()> {
    if !(256..=16384).contains(&modulus_length) || !modulus_length.is_multiple_of(8) {
        return Err(CryptoError::operation("Invalid RSA modulusLength"));
    }
    let exp_trimmed = trim_leading_zeros(public_exponent);
    if exp_trimmed != [1, 0, 1] && exp_trimmed != [3] {
        return Err(CryptoError::operation(
            "The publicExponent must be 3 or 65537",
        ));
    }
    Ok(())
}

pub fn generate_rsa(
    modulus_length: u32,
    public_exponent: &[u8],
) -> Result<(RsaPublicKey, RsaPrivateKey)> {
    validate_rsa_params(modulus_length, public_exponent)?;
    let exp = BigUint::from_bytes_be(trim_leading_zeros(public_exponent));
    let mut sk = RsaPrivateKey::new_with_exp(&mut OsRng, modulus_length as usize, &exp)
        .map_err(|_| CryptoError::operation("RSA key generation failed"))?;
    let _ = sk.precompute();
    let pk = sk.to_public_key();
    Ok((pk, sk))
}

fn extract_meta<K: PublicKeyParts>(key: &K) -> (u32, Vec<u8>) {
    (
        key.n().bits() as u32,
        trim_leading_zeros(&key.e().to_bytes_be()).to_vec(),
    )
}

pub fn import_spki(bytes: &[u8]) -> Result<(RsaPublicKey, u32, Vec<u8>)> {
    let pk = RsaPublicKey::from_public_key_der(bytes)
        .map_err(|_| CryptoError::data("Invalid RSA SPKI key"))?;
    let (mod_len, exp) = extract_meta(&pk);
    Ok((pk, mod_len, exp))
}

pub fn export_spki(pk: &RsaPublicKey) -> Result<Vec<u8>> {
    pk.to_public_key_der()
        .map(|d| d.as_bytes().to_vec())
        .map_err(|_| CryptoError::operation("Failed to export RSA SPKI"))
}

pub fn import_pkcs8(bytes: &[u8]) -> Result<(RsaPrivateKey, u32, Vec<u8>)> {
    let mut sk = RsaPrivateKey::from_pkcs8_der(bytes)
        .map_err(|_| CryptoError::data("Invalid RSA PKCS#8 key"))?;
    let _ = sk.precompute();
    let (mod_len, exp) = extract_meta(&sk);
    Ok((sk, mod_len, exp))
}

pub fn export_pkcs8(sk: &RsaPrivateKey) -> Result<Vec<u8>> {
    sk.to_pkcs8_der()
        .map(|d| d.as_bytes().to_vec())
        .map_err(|_| CryptoError::operation("Failed to export RSA PKCS#8"))
}

pub fn export_pub_jwk(key: &CryptoKey, pk: &RsaPublicKey) -> String {
    let (kind, hash) = rsa_hash_from_key(key);
    serde_json::json!({
        "kty": "RSA",
        "alg": jwk_alg(kind, hash),
        "n": b64u_encode(&pk.n().to_bytes_be()),
        "e": b64u_encode(trim_leading_zeros(&pk.e().to_bytes_be())),
        "ext": key.extractable,
        "key_ops": usage::to_strings(key.usages),
    })
    .to_string()
}

pub fn export_priv_jwk(key: &CryptoKey, sk: &RsaPrivateKey) -> String {
    let (kind, hash) = rsa_hash_from_key(key);
    let primes = sk.primes();
    let p = &primes[0];
    let q = &primes[1];
    let one = BigUint::from(1u8);
    let dp = sk.d() % (p - &one);
    let dq = sk.d() % (q - &one);
    let qi = sk.crt_coefficient().unwrap_or_else(|| BigUint::from(0u8));
    serde_json::json!({
        "kty": "RSA",
        "alg": jwk_alg(kind, hash),
        "n": b64u_encode(&sk.n().to_bytes_be()),
        "e": b64u_encode(trim_leading_zeros(&sk.e().to_bytes_be())),
        "d": b64u_encode(&sk.d().to_bytes_be()),
        "p": b64u_encode(&p.to_bytes_be()),
        "q": b64u_encode(&q.to_bytes_be()),
        "dp": b64u_encode(&dp.to_bytes_be()),
        "dq": b64u_encode(&dq.to_bytes_be()),
        "qi": b64u_encode(&qi.to_bytes_be()),
        "ext": key.extractable,
        "key_ops": usage::to_strings(key.usages),
    })
    .to_string()
}

pub fn import_jwk(
    jwk: &JwkInput,
    expected_kind: RsaKind,
    hash: HashAlg,
) -> Result<(bool, u32, Vec<u8>, KeyMaterial)> {
    if jwk.kty.as_deref() != Some("RSA") {
        return Err(CryptoError::data("The JWK 'kty' member must be 'RSA'"));
    }
    if let Some(alg) = jwk.alg.as_deref()
        && alg != jwk_alg(expected_kind, hash)
    {
        return Err(CryptoError::data(
            "The JWK 'alg' member does not match the specified RSA algorithm",
        ));
    }
    if jwk.has_oth {
        return Err(CryptoError::data(
            "Multi-prime RSA JWK ('oth') is not supported",
        ));
    }
    let n = BigUint::from_bytes_be(&b64u_decode(
        jwk.n
            .as_deref()
            .ok_or_else(|| CryptoError::data("RSA JWK requires 'n'"))?,
    )?);
    let e = BigUint::from_bytes_be(&b64u_decode(
        jwk.e
            .as_deref()
            .ok_or_else(|| CryptoError::data("RSA JWK requires 'e'"))?,
    )?);
    if let Some(d_str) = jwk.d.as_deref() {
        let d = BigUint::from_bytes_be(&b64u_decode(d_str)?);
        let p = BigUint::from_bytes_be(&b64u_decode(
            jwk.p
                .as_deref()
                .ok_or_else(|| CryptoError::data("RSA private JWK requires 'p'"))?,
        )?);
        let q = BigUint::from_bytes_be(&b64u_decode(
            jwk.q
                .as_deref()
                .ok_or_else(|| CryptoError::data("RSA private JWK requires 'q'"))?,
        )?);
        let dp = BigUint::from_bytes_be(&b64u_decode(
            jwk.dp
                .as_deref()
                .ok_or_else(|| CryptoError::data("RSA private JWK requires 'dp'"))?,
        )?);
        let dq = BigUint::from_bytes_be(&b64u_decode(
            jwk.dq
                .as_deref()
                .ok_or_else(|| CryptoError::data("RSA private JWK requires 'dq'"))?,
        )?);
        let qi = BigUint::from_bytes_be(&b64u_decode(
            jwk.qi
                .as_deref()
                .ok_or_else(|| CryptoError::data("RSA private JWK requires 'qi'"))?,
        )?);
        let one = BigUint::from(1u8);
        if &p * &q != n
            || p <= one
            || q <= one
            || &d % (&p - &one) != dp
            || &d % (&q - &one) != dq
            || (&qi * &q) % &p != one
        {
            return Err(CryptoError::data("RSA JWK CRT parameters are invalid"));
        }
        let mut sk = RsaPrivateKey::from_components(n, e, d, vec![p, q])
            .map_err(|_| CryptoError::data("Invalid RSA private JWK components"))?;
        sk.validate()
            .map_err(|_| CryptoError::data("RSA private JWK failed validation"))?;
        let _ = sk.precompute();
        let (mod_len, exp) = extract_meta(&sk);
        Ok((true, mod_len, exp, KeyMaterial::RsaPrivate(Box::new(sk))))
    } else {
        if jwk.p.is_some()
            || jwk.q.is_some()
            || jwk.dp.is_some()
            || jwk.dq.is_some()
            || jwk.qi.is_some()
        {
            return Err(CryptoError::data(
                "RSA public JWK must not include private components",
            ));
        }
        let pk = RsaPublicKey::new(n, e)
            .map_err(|_| CryptoError::data("Invalid RSA public JWK components"))?;
        let (mod_len, exp) = extract_meta(&pk);
        Ok((false, mod_len, exp, KeyMaterial::RsaPublic(Box::new(pk))))
    }
}

pub fn pkcs1v15_sign(sk: &RsaPrivateKey, hash: HashAlg, data: &[u8]) -> Result<Vec<u8>> {
    let hashed = digest(hash, data);
    let scheme = match hash {
        HashAlg::Sha1 => Pkcs1v15Sign::new::<Sha1>(),
        HashAlg::Sha256 => Pkcs1v15Sign::new::<Sha256>(),
        HashAlg::Sha384 => Pkcs1v15Sign::new::<Sha384>(),
        HashAlg::Sha512 => Pkcs1v15Sign::new::<Sha512>(),
    };
    sk.sign_with_rng(&mut OsRng, scheme, &hashed)
        .map_err(|_| CryptoError::operation("RSASSA-PKCS1-v1_5 signing failed"))
}

pub fn pkcs1v15_verify(pk: &RsaPublicKey, hash: HashAlg, signature: &[u8], data: &[u8]) -> bool {
    let hashed = digest(hash, data);
    let scheme = match hash {
        HashAlg::Sha1 => Pkcs1v15Sign::new::<Sha1>(),
        HashAlg::Sha256 => Pkcs1v15Sign::new::<Sha256>(),
        HashAlg::Sha384 => Pkcs1v15Sign::new::<Sha384>(),
        HashAlg::Sha512 => Pkcs1v15Sign::new::<Sha512>(),
    };
    pk.verify(scheme, &hashed, signature).is_ok()
}

pub fn pss_sign(
    sk: &RsaPrivateKey,
    hash: HashAlg,
    salt_length: u32,
    data: &[u8],
) -> Result<Vec<u8>> {
    let hashed = digest(hash, data);
    let salt_len = salt_length as usize;
    let scheme = match hash {
        HashAlg::Sha1 => Pss::new_with_salt::<Sha1>(salt_len),
        HashAlg::Sha256 => Pss::new_with_salt::<Sha256>(salt_len),
        HashAlg::Sha384 => Pss::new_with_salt::<Sha384>(salt_len),
        HashAlg::Sha512 => Pss::new_with_salt::<Sha512>(salt_len),
    };
    sk.sign_with_rng(&mut OsRng, scheme, &hashed)
        .map_err(|_| CryptoError::operation("RSA-PSS signing failed"))
}

pub fn pss_verify(
    pk: &RsaPublicKey,
    hash: HashAlg,
    salt_length: u32,
    signature: &[u8],
    data: &[u8],
) -> bool {
    let hashed = digest(hash, data);
    let salt_len = salt_length as usize;
    let scheme = match hash {
        HashAlg::Sha1 => Pss::new_with_salt::<Sha1>(salt_len),
        HashAlg::Sha256 => Pss::new_with_salt::<Sha256>(salt_len),
        HashAlg::Sha384 => Pss::new_with_salt::<Sha384>(salt_len),
        HashAlg::Sha512 => Pss::new_with_salt::<Sha512>(salt_len),
    };
    pk.verify(scheme, &hashed, signature).is_ok()
}

/// RFC 8017 MGF1 mask generation over `HashAlg`.
fn mgf1_xor(hash: HashAlg, seed: &[u8], target: &mut [u8]) {
    let mut input = Vec::with_capacity(seed.len() + 4);
    for (counter, chunk) in target.chunks_mut(hash.output_len()).enumerate() {
        input.clear();
        input.extend_from_slice(seed);
        input.extend_from_slice(&(counter as u32).to_be_bytes());
        let mask = digest(hash, &input);
        for (dst, m) in chunk.iter_mut().zip(mask.iter()) {
            *dst ^= m;
        }
    }
}

/// RFC 8017 EME-OAEP encryption supporting arbitrary binary (non-UTF-8) labels.
pub fn oaep_encrypt(pk: &RsaPublicKey, hash: HashAlg, label: &[u8], msg: &[u8]) -> Result<Vec<u8>> {
    let k = pk.size();
    let h_len = hash.output_len();
    if k < 2 * h_len + 2 || msg.len() > k - 2 * h_len - 2 {
        return Err(CryptoError::operation("RSA-OAEP message too long"));
    }
    let l_hash = digest(hash, label);
    let ps_len = k - msg.len() - 2 * h_len - 2;
    let mut db = Vec::with_capacity(k - h_len - 1);
    db.extend_from_slice(&l_hash);
    db.resize(h_len + ps_len, 0);
    db.push(0x01);
    db.extend_from_slice(msg);

    let mut seed = vec![0u8; h_len];
    OsRng.fill_bytes(&mut seed);

    mgf1_xor(hash, &seed, &mut db);
    mgf1_xor(hash, &db, &mut seed);

    let mut em = Vec::with_capacity(k);
    em.push(0x00);
    em.extend_from_slice(&seed);
    em.extend_from_slice(&db);

    let m = BigUint::from_bytes_be(&em);
    let c = m.modpow(pk.e(), pk.n());
    Ok(biguint_to_be_pad(&c, k))
}

/// RFC 8017 EME-OAEP decryption supporting arbitrary binary labels with
/// constant-time padding/hash checks.
pub fn oaep_decrypt(sk: &RsaPrivateKey, hash: HashAlg, label: &[u8], ct: &[u8]) -> Result<Vec<u8>> {
    let k = sk.size();
    let h_len = hash.output_len();
    if ct.len() != k || k < 2 * h_len + 2 {
        return Err(CryptoError::operation("RSA-OAEP decryption failed"));
    }
    let c = BigUint::from_bytes_be(ct);
    if &c >= sk.n() {
        return Err(CryptoError::operation("RSA-OAEP decryption failed"));
    }
    let m = c.modpow(sk.d(), sk.n());
    let em = biguint_to_be_pad(&m, k);

    let first_byte_ok = em[0].ct_eq(&0x00);
    let mut seed = em[1..1 + h_len].to_vec();
    let mut db = em[1 + h_len..].to_vec();

    mgf1_xor(hash, &db, &mut seed);
    mgf1_xor(hash, &seed, &mut db);

    let l_hash = digest(hash, label);
    let l_hash_ok = db[..h_len].ct_eq(&l_hash);

    let mut found_one = subtle::Choice::from(0u8);
    let mut invalid_zero = subtle::Choice::from(0u8);
    let mut msg_start = 0usize;
    for (i, &b) in db[h_len..].iter().enumerate() {
        let is_one = b.ct_eq(&0x01);
        let is_zero = b.ct_eq(&0x00);
        let new_one = is_one & !found_one;
        msg_start = if bool::from(new_one) {
            h_len + i + 1
        } else {
            msg_start
        };
        invalid_zero |= !found_one & !is_zero & !is_one;
        found_one |= is_one;
    }

    let ok = first_byte_ok & l_hash_ok & found_one & !invalid_zero;
    if !bool::from(ok) {
        return Err(CryptoError::operation("RSA-OAEP decryption failed"));
    }
    Ok(db[msg_start..].to_vec())
}
