//! Elliptic-curve & OKP WebCrypto algorithms: ECDSA, ECDH (P-256/384/521), Ed25519, X25519.
use super::{
    CryptoError, CryptoKey, HashAlg, KeyMaterial, NamedCurve, Result, digest,
    jwk::{JwkInput, b64u_decode, b64u_encode},
    usage,
};
use der::oid::ObjectIdentifier;
use ed25519_dalek::{
    Signature as EdSignature, Signer as _, SigningKey, Verifier as _, VerifyingKey,
};
use p256::ecdsa::signature::hazmat::{PrehashSigner, PrehashVerifier};
use pkcs8::{AlgorithmIdentifierRef, DecodePrivateKey, EncodePrivateKey, PrivateKeyInfo};
use rand_core::OsRng;
use spki::{DecodePublicKey, EncodePublicKey, SubjectPublicKeyInfoOwned};
use x25519_dalek::{PublicKey as X25519Public, StaticSecret as X25519Secret};

const ED25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];
const ED25519_PKCS8_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];
const X25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00,
];
const X25519_PKCS8_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x04, 0x22, 0x04, 0x20,
];
const OID_ED25519: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.101.112");
const OID_X25519: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.101.110");

fn truncate_bits(mut bytes: Vec<u8>, max_bits: u32, length: Option<u32>) -> Result<Vec<u8>> {
    let Some(bits) = length else {
        return Ok(bytes);
    };
    if bits > max_bits {
        return Err(CryptoError::operation(
            "Requested derived bit length exceeds curve field size",
        ));
    }
    if bits == 0 {
        return Ok(Vec::new());
    }
    let out_len = bits.div_ceil(8) as usize;
    bytes.truncate(out_len);
    let rem = bits % 8;
    if rem != 0 {
        let mask = !((1u8 << (8 - rem)) - 1);
        if let Some(last) = bytes.last_mut() {
            *last &= mask;
        }
    }
    Ok(bytes)
}

fn pad_left(bytes: &[u8], width: usize) -> Result<Vec<u8>> {
    if bytes.len() == width {
        return Ok(bytes.to_vec());
    }
    if bytes.len() > width {
        return Err(CryptoError::data("EC JWK coordinate has invalid length"));
    }
    let mut out = vec![0u8; width];
    out[width - bytes.len()..].copy_from_slice(bytes);
    Ok(out)
}

pub fn generate_ec(curve: NamedCurve) -> (Vec<u8>, Vec<u8>) {
    match curve {
        NamedCurve::P256 => {
            let sk = p256::SecretKey::random(&mut OsRng);
            let pk = sk.public_key();
            (
                pk.to_sec1_bytes().into_vec(),
                sk.to_bytes().as_slice().to_vec(),
            )
        }
        NamedCurve::P384 => {
            let sk = p384::SecretKey::random(&mut OsRng);
            let pk = sk.public_key();
            (
                pk.to_sec1_bytes().into_vec(),
                sk.to_bytes().as_slice().to_vec(),
            )
        }
        NamedCurve::P521 => {
            let sk = p521::SecretKey::random(&mut OsRng);
            let pk = sk.public_key();
            (
                pk.to_sec1_bytes().into_vec(),
                sk.to_bytes().as_slice().to_vec(),
            )
        }
    }
}

pub fn import_ec_raw(curve: NamedCurve, bytes: &[u8]) -> Result<Vec<u8>> {
    match curve {
        NamedCurve::P256 => p256::PublicKey::from_sec1_bytes(bytes)
            .map(|pk| pk.to_sec1_bytes().into_vec())
            .map_err(|_| CryptoError::data("Invalid P-256 public key")),
        NamedCurve::P384 => p384::PublicKey::from_sec1_bytes(bytes)
            .map(|pk| pk.to_sec1_bytes().into_vec())
            .map_err(|_| CryptoError::data("Invalid P-384 public key")),
        NamedCurve::P521 => p521::PublicKey::from_sec1_bytes(bytes)
            .map(|pk| pk.to_sec1_bytes().into_vec())
            .map_err(|_| CryptoError::data("Invalid P-521 public key")),
    }
}

pub fn import_ec_spki(curve: NamedCurve, bytes: &[u8]) -> Result<Vec<u8>> {
    match curve {
        NamedCurve::P256 => p256::PublicKey::from_public_key_der(bytes)
            .map(|pk| pk.to_sec1_bytes().into_vec())
            .map_err(|_| CryptoError::data("Invalid P-256 SPKI key")),
        NamedCurve::P384 => p384::PublicKey::from_public_key_der(bytes)
            .map(|pk| pk.to_sec1_bytes().into_vec())
            .map_err(|_| CryptoError::data("Invalid P-384 SPKI key")),
        NamedCurve::P521 => p521::PublicKey::from_public_key_der(bytes)
            .map(|pk| pk.to_sec1_bytes().into_vec())
            .map_err(|_| CryptoError::data("Invalid P-521 SPKI key")),
    }
}

pub fn export_ec_spki(curve: NamedCurve, sec1: &[u8]) -> Result<Vec<u8>> {
    match curve {
        NamedCurve::P256 => p256::PublicKey::from_sec1_bytes(sec1)
            .and_then(|pk| {
                pk.to_public_key_der()
                    .map_err(|_| p256::elliptic_curve::Error)
            })
            .map(|d| d.as_bytes().to_vec())
            .map_err(|_| CryptoError::operation("Failed to export P-256 SPKI")),
        NamedCurve::P384 => p384::PublicKey::from_sec1_bytes(sec1)
            .and_then(|pk| {
                pk.to_public_key_der()
                    .map_err(|_| p384::elliptic_curve::Error)
            })
            .map(|d| d.as_bytes().to_vec())
            .map_err(|_| CryptoError::operation("Failed to export P-384 SPKI")),
        NamedCurve::P521 => p521::PublicKey::from_sec1_bytes(sec1)
            .and_then(|pk| {
                pk.to_public_key_der()
                    .map_err(|_| p521::elliptic_curve::Error)
            })
            .map(|d| d.as_bytes().to_vec())
            .map_err(|_| CryptoError::operation("Failed to export P-521 SPKI")),
    }
}

pub fn import_ec_pkcs8(curve: NamedCurve, bytes: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    match curve {
        NamedCurve::P256 => p256::SecretKey::from_pkcs8_der(bytes)
            .map(|sk| {
                (
                    sk.to_bytes().as_slice().to_vec(),
                    sk.public_key().to_sec1_bytes().into_vec(),
                )
            })
            .map_err(|_| CryptoError::data("Invalid P-256 PKCS#8 key")),
        NamedCurve::P384 => p384::SecretKey::from_pkcs8_der(bytes)
            .map(|sk| {
                (
                    sk.to_bytes().as_slice().to_vec(),
                    sk.public_key().to_sec1_bytes().into_vec(),
                )
            })
            .map_err(|_| CryptoError::data("Invalid P-384 PKCS#8 key")),
        NamedCurve::P521 => p521::SecretKey::from_pkcs8_der(bytes)
            .map(|sk| {
                (
                    sk.to_bytes().as_slice().to_vec(),
                    sk.public_key().to_sec1_bytes().into_vec(),
                )
            })
            .map_err(|_| CryptoError::data("Invalid P-521 PKCS#8 key")),
    }
}

pub fn export_ec_pkcs8(curve: NamedCurve, scalar: &[u8], _pub_sec1: &[u8]) -> Result<Vec<u8>> {
    match curve {
        NamedCurve::P256 => p256::SecretKey::from_slice(scalar)
            .map_err(|_| CryptoError::operation("Invalid P-256 scalar"))?
            .to_pkcs8_der()
            .map(|d| d.as_bytes().to_vec())
            .map_err(|_| CryptoError::operation("Failed to export P-256 PKCS#8")),
        NamedCurve::P384 => p384::SecretKey::from_slice(scalar)
            .map_err(|_| CryptoError::operation("Invalid P-384 scalar"))?
            .to_pkcs8_der()
            .map(|d| d.as_bytes().to_vec())
            .map_err(|_| CryptoError::operation("Failed to export P-384 PKCS#8")),
        NamedCurve::P521 => p521::SecretKey::from_slice(scalar)
            .map_err(|_| CryptoError::operation("Invalid P-521 scalar"))?
            .to_pkcs8_der()
            .map(|d| d.as_bytes().to_vec())
            .map_err(|_| CryptoError::operation("Failed to export P-521 PKCS#8")),
    }
}

pub fn import_ec_jwk(curve: NamedCurve, jwk: &JwkInput) -> Result<KeyMaterial> {
    if jwk.kty.as_deref() != Some("EC") {
        return Err(CryptoError::data("The JWK 'kty' member must be 'EC'"));
    }
    if jwk.crv.as_deref() != Some(curve.canonical_name()) {
        return Err(CryptoError::data(
            "The JWK 'crv' member does not match the specified namedCurve",
        ));
    }
    let width = curve.field_bytes();
    let x = pad_left(
        &b64u_decode(
            jwk.x
                .as_deref()
                .ok_or_else(|| CryptoError::data("The JWK 'x' member is required"))?,
        )?,
        width,
    )?;
    let y = pad_left(
        &b64u_decode(
            jwk.y
                .as_deref()
                .ok_or_else(|| CryptoError::data("The JWK 'y' member is required"))?,
        )?,
        width,
    )?;
    let mut sec1 = Vec::with_capacity(1 + width * 2);
    sec1.push(0x04);
    sec1.extend_from_slice(&x);
    sec1.extend_from_slice(&y);
    let canonical_pub = import_ec_raw(curve, &sec1)?;
    if let Some(d_str) = jwk.d.as_deref() {
        let scalar = pad_left(&b64u_decode(d_str)?, width)?;
        let derived_pub = match curve {
            NamedCurve::P256 => p256::SecretKey::from_slice(&scalar)
                .map_err(|_| CryptoError::data("Invalid P-256 private scalar"))?
                .public_key()
                .to_sec1_bytes()
                .into_vec(),
            NamedCurve::P384 => p384::SecretKey::from_slice(&scalar)
                .map_err(|_| CryptoError::data("Invalid P-384 private scalar"))?
                .public_key()
                .to_sec1_bytes()
                .into_vec(),
            NamedCurve::P521 => p521::SecretKey::from_slice(&scalar)
                .map_err(|_| CryptoError::data("Invalid P-521 private scalar"))?
                .public_key()
                .to_sec1_bytes()
                .into_vec(),
        };
        if derived_pub != canonical_pub {
            return Err(CryptoError::data(
                "EC JWK public coordinates do not match private scalar",
            ));
        }
        Ok(KeyMaterial::EcPrivate {
            curve,
            scalar,
            pub_sec1: canonical_pub,
        })
    } else {
        Ok(KeyMaterial::EcPublic {
            curve,
            sec1: canonical_pub,
        })
    }
}

pub fn export_ec_pub_jwk(key: &CryptoKey, curve: NamedCurve, sec1: &[u8]) -> String {
    let w = curve.field_bytes();
    let x = b64u_encode(&sec1[1..1 + w]);
    let y = b64u_encode(&sec1[1 + w..1 + 2 * w]);
    serde_json::json!({
        "kty": "EC",
        "crv": curve.canonical_name(),
        "x": x,
        "y": y,
        "ext": key.extractable,
        "key_ops": usage::to_strings(key.usages),
    })
    .to_string()
}

pub fn export_ec_priv_jwk(
    key: &CryptoKey,
    curve: NamedCurve,
    scalar: &[u8],
    sec1: &[u8],
) -> String {
    let w = curve.field_bytes();
    let x = b64u_encode(&sec1[1..1 + w]);
    let y = b64u_encode(&sec1[1 + w..1 + 2 * w]);
    let d = b64u_encode(scalar);
    serde_json::json!({
        "kty": "EC",
        "crv": curve.canonical_name(),
        "x": x,
        "y": y,
        "d": d,
        "ext": key.extractable,
        "key_ops": usage::to_strings(key.usages),
    })
    .to_string()
}

fn ecdsa_digest_field(curve: NamedCurve, hash: HashAlg, data: &[u8]) -> Vec<u8> {
    let hashed = digest(hash, data);
    let width = curve.field_bytes();
    if hashed.len() < width {
        let mut padded = vec![0u8; width];
        padded[width - hashed.len()..].copy_from_slice(&hashed);
        padded
    } else {
        hashed
    }
}

pub fn ecdsa_sign(curve: NamedCurve, hash: HashAlg, scalar: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let hashed = ecdsa_digest_field(curve, hash, data);
    match curve {
        NamedCurve::P256 => {
            let sk = p256::ecdsa::SigningKey::from_slice(scalar)
                .map_err(|_| CryptoError::operation("Invalid P-256 signing key"))?;
            let sig: p256::ecdsa::Signature = sk
                .sign_prehash(&hashed)
                .map_err(|_| CryptoError::operation("ECDSA P-256 signing failed"))?;
            Ok(sig.to_bytes().to_vec())
        }
        NamedCurve::P384 => {
            let sk = p384::ecdsa::SigningKey::from_slice(scalar)
                .map_err(|_| CryptoError::operation("Invalid P-384 signing key"))?;
            let sig: p384::ecdsa::Signature = sk
                .sign_prehash(&hashed)
                .map_err(|_| CryptoError::operation("ECDSA P-384 signing failed"))?;
            Ok(sig.to_bytes().to_vec())
        }
        NamedCurve::P521 => {
            let sk = p521::ecdsa::SigningKey::from_slice(scalar)
                .map_err(|_| CryptoError::operation("Invalid P-521 signing key"))?;
            let sig: p521::ecdsa::Signature = sk
                .sign_prehash(&hashed)
                .map_err(|_| CryptoError::operation("ECDSA P-521 signing failed"))?;
            Ok(sig.to_bytes().to_vec())
        }
    }
}

pub fn ecdsa_verify(
    curve: NamedCurve,
    hash: HashAlg,
    sec1: &[u8],
    signature: &[u8],
    data: &[u8],
) -> bool {
    let hashed = ecdsa_digest_field(curve, hash, data);
    match curve {
        NamedCurve::P256 => {
            let Ok(vk) = p256::ecdsa::VerifyingKey::from_sec1_bytes(sec1) else {
                return false;
            };
            let Ok(sig) = p256::ecdsa::Signature::from_slice(signature) else {
                return false;
            };
            vk.verify_prehash(&hashed, &sig).is_ok()
        }
        NamedCurve::P384 => {
            let Ok(vk) = p384::ecdsa::VerifyingKey::from_sec1_bytes(sec1) else {
                return false;
            };
            let Ok(sig) = p384::ecdsa::Signature::from_slice(signature) else {
                return false;
            };
            vk.verify_prehash(&hashed, &sig).is_ok()
        }
        NamedCurve::P521 => {
            let Ok(vk) = p521::ecdsa::VerifyingKey::from_sec1_bytes(sec1) else {
                return false;
            };
            let Ok(sig) = p521::ecdsa::Signature::from_slice(signature) else {
                return false;
            };
            vk.verify_prehash(&hashed, &sig).is_ok()
        }
    }
}

pub fn ecdh_derive(
    curve: NamedCurve,
    scalar: &[u8],
    peer_sec1: &[u8],
    length: Option<u32>,
) -> Result<Vec<u8>> {
    let raw = match curve {
        NamedCurve::P256 => {
            let sk = p256::SecretKey::from_slice(scalar)
                .map_err(|_| CryptoError::operation("Invalid P-256 private key"))?;
            let pk = p256::PublicKey::from_sec1_bytes(peer_sec1)
                .map_err(|_| CryptoError::operation("Invalid P-256 public key"))?;
            let secret = p256::ecdh::diffie_hellman(sk.to_nonzero_scalar(), pk.as_affine());
            secret.raw_secret_bytes().to_vec()
        }
        NamedCurve::P384 => {
            let sk = p384::SecretKey::from_slice(scalar)
                .map_err(|_| CryptoError::operation("Invalid P-384 private key"))?;
            let pk = p384::PublicKey::from_sec1_bytes(peer_sec1)
                .map_err(|_| CryptoError::operation("Invalid P-384 public key"))?;
            let secret = p384::ecdh::diffie_hellman(sk.to_nonzero_scalar(), pk.as_affine());
            secret.raw_secret_bytes().to_vec()
        }
        NamedCurve::P521 => {
            let sk = p521::SecretKey::from_slice(scalar)
                .map_err(|_| CryptoError::operation("Invalid P-521 private key"))?;
            let pk = p521::PublicKey::from_sec1_bytes(peer_sec1)
                .map_err(|_| CryptoError::operation("Invalid P-521 public key"))?;
            let secret = p521::ecdh::diffie_hellman(sk.to_nonzero_scalar(), pk.as_affine());
            secret.raw_secret_bytes().to_vec()
        }
    };
    truncate_bits(raw, curve.field_bits(), length)
}

pub fn generate_ed25519() -> ([u8; 32], [u8; 32]) {
    let sk = SigningKey::generate(&mut OsRng);
    let pk = sk.verifying_key().to_bytes();
    (pk, sk.to_bytes())
}

pub fn import_ed25519_raw(bytes: &[u8]) -> Result<[u8; 32]> {
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| CryptoError::data("Ed25519 raw public key must be 32 bytes"))?;
    VerifyingKey::from_bytes(&arr)
        .map(|vk| vk.to_bytes())
        .map_err(|_| CryptoError::data("Invalid Ed25519 public key"))
}

pub fn export_ed25519_spki(pub_bytes: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(44);
    out.extend_from_slice(&ED25519_SPKI_PREFIX);
    out.extend_from_slice(pub_bytes);
    out
}

pub fn import_ed25519_spki(bytes: &[u8]) -> Result<[u8; 32]> {
    let spki = SubjectPublicKeyInfoOwned::try_from(bytes)
        .map_err(|_| CryptoError::data("Invalid Ed25519 SPKI"))?;
    if spki.algorithm.oid != OID_ED25519 || spki.algorithm.parameters.is_some() {
        return Err(CryptoError::data("SPKI algorithm is not Ed25519"));
    }
    let raw = spki
        .subject_public_key
        .as_bytes()
        .ok_or_else(|| CryptoError::data("Invalid Ed25519 SPKI bitstring"))?;
    import_ed25519_raw(raw)
}

pub fn export_ed25519_pkcs8(priv_bytes: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(48);
    out.extend_from_slice(&ED25519_PKCS8_PREFIX);
    out.extend_from_slice(priv_bytes);
    out
}

fn parse_okp_pkcs8(bytes: &[u8], expected_oid: ObjectIdentifier, name: &str) -> Result<[u8; 32]> {
    let pki = PrivateKeyInfo::try_from(bytes)
        .map_err(|_| CryptoError::data(format!("Invalid {name} PKCS#8")))?;
    let alg: AlgorithmIdentifierRef<'_> = pki.algorithm;
    if alg.oid != expected_oid || alg.parameters.is_some() {
        return Err(CryptoError::data(format!("PKCS#8 algorithm is not {name}")));
    }
    let inner = pki.private_key;
    if inner.len() != 34 || inner[0] != 0x04 || inner[1] != 0x20 {
        return Err(CryptoError::data(format!(
            "Invalid {name} PKCS#8 private key octet string"
        )));
    }
    Ok(inner[2..].try_into().unwrap())
}

pub fn import_ed25519_pkcs8(bytes: &[u8]) -> Result<[u8; 32]> {
    parse_okp_pkcs8(bytes, OID_ED25519, "Ed25519")
}

pub fn import_ed25519_jwk(jwk: &JwkInput) -> Result<KeyMaterial> {
    if jwk.kty.as_deref() != Some("OKP") || jwk.crv.as_deref() != Some("Ed25519") {
        return Err(CryptoError::data(
            "Ed25519 JWK requires kty='OKP' and crv='Ed25519'",
        ));
    }
    if let Some(alg) = jwk.alg.as_deref()
        && !matches!(alg, "Ed25519" | "EdDSA")
    {
        return Err(CryptoError::data("Invalid Ed25519 JWK 'alg'"));
    }
    let x = import_ed25519_raw(&b64u_decode(
        jwk.x
            .as_deref()
            .ok_or_else(|| CryptoError::data("The JWK 'x' member is required"))?,
    )?)?;
    if let Some(d_str) = jwk.d.as_deref() {
        let d_bytes = b64u_decode(d_str)?;
        let d: [u8; 32] = d_bytes
            .try_into()
            .map_err(|_| CryptoError::data("Ed25519 JWK 'd' must be 32 bytes"))?;
        let derived = SigningKey::from_bytes(&d).verifying_key().to_bytes();
        if derived != x {
            return Err(CryptoError::data(
                "Ed25519 JWK 'x' does not match private key 'd'",
            ));
        }
        Ok(KeyMaterial::Ed25519Private(d))
    } else {
        Ok(KeyMaterial::Ed25519Public(x))
    }
}

pub fn export_ed25519_pub_jwk(key: &CryptoKey, pub_bytes: &[u8; 32]) -> String {
    serde_json::json!({
        "kty": "OKP",
        "crv": "Ed25519",
        "alg": "Ed25519",
        "x": b64u_encode(pub_bytes),
        "ext": key.extractable,
        "key_ops": usage::to_strings(key.usages),
    })
    .to_string()
}

pub fn export_ed25519_priv_jwk(key: &CryptoKey, priv_bytes: &[u8; 32]) -> String {
    let pub_bytes = SigningKey::from_bytes(priv_bytes)
        .verifying_key()
        .to_bytes();
    serde_json::json!({
        "kty": "OKP",
        "crv": "Ed25519",
        "alg": "Ed25519",
        "x": b64u_encode(&pub_bytes),
        "d": b64u_encode(priv_bytes),
        "ext": key.extractable,
        "key_ops": usage::to_strings(key.usages),
    })
    .to_string()
}

pub fn ed25519_sign(priv_bytes: &[u8; 32], data: &[u8]) -> Vec<u8> {
    SigningKey::from_bytes(priv_bytes)
        .sign(data)
        .to_bytes()
        .to_vec()
}

pub fn ed25519_verify(pub_bytes: &[u8; 32], signature: &[u8], data: &[u8]) -> bool {
    let Ok(vk) = VerifyingKey::from_bytes(pub_bytes) else {
        return false;
    };
    let Ok(sig_arr) = <[u8; 64]>::try_from(signature) else {
        return false;
    };
    let sig = EdSignature::from_bytes(&sig_arr);
    vk.verify(data, &sig).is_ok()
}

pub fn generate_x25519() -> ([u8; 32], [u8; 32]) {
    let sk = X25519Secret::random_from_rng(OsRng);
    let pk = X25519Public::from(&sk);
    (pk.to_bytes(), sk.to_bytes())
}

pub fn import_x25519_raw(bytes: &[u8]) -> Result<[u8; 32]> {
    bytes
        .try_into()
        .map_err(|_| CryptoError::data("X25519 raw public key must be 32 bytes"))
}

pub fn export_x25519_spki(pub_bytes: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(44);
    out.extend_from_slice(&X25519_SPKI_PREFIX);
    out.extend_from_slice(pub_bytes);
    out
}

pub fn import_x25519_spki(bytes: &[u8]) -> Result<[u8; 32]> {
    let spki = SubjectPublicKeyInfoOwned::try_from(bytes)
        .map_err(|_| CryptoError::data("Invalid X25519 SPKI"))?;
    if spki.algorithm.oid != OID_X25519 || spki.algorithm.parameters.is_some() {
        return Err(CryptoError::data("SPKI algorithm is not X25519"));
    }
    let raw = spki
        .subject_public_key
        .as_bytes()
        .ok_or_else(|| CryptoError::data("Invalid X25519 SPKI bitstring"))?;
    import_x25519_raw(raw)
}

pub fn export_x25519_pkcs8(priv_bytes: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(48);
    out.extend_from_slice(&X25519_PKCS8_PREFIX);
    out.extend_from_slice(priv_bytes);
    out
}

pub fn import_x25519_pkcs8(bytes: &[u8]) -> Result<[u8; 32]> {
    parse_okp_pkcs8(bytes, OID_X25519, "X25519")
}

pub fn import_x25519_jwk(jwk: &JwkInput) -> Result<KeyMaterial> {
    if jwk.kty.as_deref() != Some("OKP") || jwk.crv.as_deref() != Some("X25519") {
        return Err(CryptoError::data(
            "X25519 JWK requires kty='OKP' and crv='X25519'",
        ));
    }
    if jwk.alg.is_some() {
        return Err(CryptoError::data("X25519 JWK must not specify 'alg'"));
    }
    let x = import_x25519_raw(&b64u_decode(
        jwk.x
            .as_deref()
            .ok_or_else(|| CryptoError::data("The JWK 'x' member is required"))?,
    )?)?;
    if let Some(d_str) = jwk.d.as_deref() {
        let d_bytes = b64u_decode(d_str)?;
        let d: [u8; 32] = d_bytes
            .try_into()
            .map_err(|_| CryptoError::data("X25519 JWK 'd' must be 32 bytes"))?;
        let derived = X25519Public::from(&X25519Secret::from(d)).to_bytes();
        if derived != x {
            return Err(CryptoError::data(
                "X25519 JWK 'x' does not match private key 'd'",
            ));
        }
        Ok(KeyMaterial::X25519Private(d))
    } else {
        Ok(KeyMaterial::X25519Public(x))
    }
}

pub fn export_x25519_pub_jwk(key: &CryptoKey, pub_bytes: &[u8; 32]) -> String {
    serde_json::json!({
        "kty": "OKP",
        "crv": "X25519",
        "x": b64u_encode(pub_bytes),
        "ext": key.extractable,
        "key_ops": usage::to_strings(key.usages),
    })
    .to_string()
}

pub fn export_x25519_priv_jwk(key: &CryptoKey, priv_bytes: &[u8; 32]) -> String {
    let pub_bytes = X25519Public::from(&X25519Secret::from(*priv_bytes)).to_bytes();
    serde_json::json!({
        "kty": "OKP",
        "crv": "X25519",
        "x": b64u_encode(&pub_bytes),
        "d": b64u_encode(priv_bytes),
        "ext": key.extractable,
        "key_ops": usage::to_strings(key.usages),
    })
    .to_string()
}

pub fn x25519_derive(
    priv_bytes: &[u8; 32],
    pub_bytes: &[u8; 32],
    length: Option<u32>,
) -> Result<Vec<u8>> {
    let secret = X25519Secret::from(*priv_bytes);
    let peer = X25519Public::from(*pub_bytes);
    let shared = secret.diffie_hellman(&peer);
    if !shared.was_contributory() {
        return Err(CryptoError::operation(
            "X25519 key agreement produced a low-order shared secret",
        ));
    }
    truncate_bits(shared.as_bytes().to_vec(), 256, length)
}
