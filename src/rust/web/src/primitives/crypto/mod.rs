//! Pure-Rust W3C Web Crypto (SubtleCrypto & CryptoKey) engine.
//! No V8 handles, Python objects, or page state live here.
mod ec;
mod jwk;
mod rsa_alg;
mod symmetric;
#[cfg(test)]
mod tests;

use crate::Object;
pub use jwk::JwkInput;
use rsa::{RsaPrivateKey, RsaPublicKey};
use sha1::{Digest as _, Sha1};
use sha2::{Sha256, Sha384, Sha512};
use uuid::Uuid;

pub fn random_uuid() -> String {
    Uuid::new_v4().to_string()
}

/// Extract 14 untouched CSPRNG bytes from each UUIDv4 sample (skipping the
/// version nibble at byte 6 and variant bits at byte 8).
pub fn fill_random(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let b = Uuid::new_v4().into_bytes();
        let raw = [
            b[0], b[1], b[2], b[3], b[4], b[5], b[7], b[9], b[10], b[11], b[12], b[13], b[14],
            b[15],
        ];
        let take = (len - out.len()).min(raw.len());
        out.extend_from_slice(&raw[..take]);
    }
    out
}

/// RFC 3174 / FIPS 180-4 SHA-1 message digest.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    Sha1::digest(data).into()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CryptoError {
    pub name: &'static str,
    pub message: String,
}

impl CryptoError {
    pub fn data(msg: impl Into<String>) -> Self {
        Self {
            name: "DataError",
            message: msg.into(),
        }
    }
    pub fn not_supported(msg: impl Into<String>) -> Self {
        Self {
            name: "NotSupportedError",
            message: msg.into(),
        }
    }
    pub fn invalid_access(msg: impl Into<String>) -> Self {
        Self {
            name: "InvalidAccessError",
            message: msg.into(),
        }
    }
    pub fn operation(msg: impl Into<String>) -> Self {
        Self {
            name: "OperationError",
            message: msg.into(),
        }
    }
    pub fn syntax(msg: impl Into<String>) -> Self {
        Self {
            name: "SyntaxError",
            message: msg.into(),
        }
    }
    pub fn type_error(msg: impl Into<String>) -> Self {
        Self {
            name: "TypeError",
            message: msg.into(),
        }
    }
}

pub type Result<T> = std::result::Result<T, CryptoError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashAlg {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl HashAlg {
    pub fn parse(name: &str) -> Result<Self> {
        match name.to_ascii_uppercase().as_str() {
            "SHA-1" => Ok(Self::Sha1),
            "SHA-256" => Ok(Self::Sha256),
            "SHA-384" => Ok(Self::Sha384),
            "SHA-512" => Ok(Self::Sha512),
            _ => Err(CryptoError::not_supported("Unrecognized algorithm name")),
        }
    }

    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
        }
    }

    pub fn block_size_bits(self) -> u32 {
        match self {
            Self::Sha1 | Self::Sha256 => 512,
            Self::Sha384 | Self::Sha512 => 1024,
        }
    }

    pub fn output_len(self) -> usize {
        match self {
            Self::Sha1 => 20,
            Self::Sha256 => 32,
            Self::Sha384 => 48,
            Self::Sha512 => 64,
        }
    }
}

pub fn digest(alg: HashAlg, data: &[u8]) -> Vec<u8> {
    match alg {
        HashAlg::Sha1 => Sha1::digest(data).to_vec(),
        HashAlg::Sha256 => Sha256::digest(data).to_vec(),
        HashAlg::Sha384 => Sha384::digest(data).to_vec(),
        HashAlg::Sha512 => Sha512::digest(data).to_vec(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedCurve {
    P256,
    P384,
    P521,
}

impl NamedCurve {
    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "P-256" => Ok(Self::P256),
            "P-384" => Ok(Self::P384),
            "P-521" => Ok(Self::P521),
            _ => Err(CryptoError::not_supported(format!(
                "Unrecognized namedCurve: {name}"
            ))),
        }
    }

    pub fn canonical_name(self) -> &'static str {
        match self {
            Self::P256 => "P-256",
            Self::P384 => "P-384",
            Self::P521 => "P-521",
        }
    }

    pub fn field_bytes(self) -> usize {
        match self {
            Self::P256 => 32,
            Self::P384 => 48,
            Self::P521 => 66,
        }
    }

    pub fn field_bits(self) -> u32 {
        match self {
            Self::P256 => 256,
            Self::P384 => 384,
            Self::P521 => 521,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyType {
    Secret,
    Public,
    Private,
}

impl KeyType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Secret => "secret",
            Self::Public => "public",
            Self::Private => "private",
        }
    }
}

pub mod usage {
    use super::{CryptoError, Result};

    pub const ENCRYPT: u8 = 1 << 0;
    pub const DECRYPT: u8 = 1 << 1;
    pub const SIGN: u8 = 1 << 2;
    pub const VERIFY: u8 = 1 << 3;
    pub const DERIVE_KEY: u8 = 1 << 4;
    pub const DERIVE_BITS: u8 = 1 << 5;
    pub const WRAP_KEY: u8 = 1 << 6;
    pub const UNWRAP_KEY: u8 = 1 << 7;

    /// Canonical WebCrypto ordering verified against Chrome 154.
    pub const ORDER: [(u8, &str); 8] = [
        (ENCRYPT, "encrypt"),
        (DECRYPT, "decrypt"),
        (SIGN, "sign"),
        (VERIFY, "verify"),
        (DERIVE_KEY, "deriveKey"),
        (DERIVE_BITS, "deriveBits"),
        (WRAP_KEY, "wrapKey"),
        (UNWRAP_KEY, "unwrapKey"),
    ];

    pub fn parse_list(list: &[String]) -> Result<u8> {
        let mut mask = 0u8;
        for item in list {
            let bit = match item.as_str() {
                "encrypt" => ENCRYPT,
                "decrypt" => DECRYPT,
                "sign" => SIGN,
                "verify" => VERIFY,
                "deriveKey" => DERIVE_KEY,
                "deriveBits" => DERIVE_BITS,
                "wrapKey" => WRAP_KEY,
                "unwrapKey" => UNWRAP_KEY,
                _ => {
                    return Err(CryptoError::type_error(format!(
                        "Failed to convert value '{item}' to KeyUsage"
                    )));
                }
            };
            mask |= bit;
        }
        Ok(mask)
    }

    pub fn to_strings(mask: u8) -> Vec<String> {
        ORDER
            .iter()
            .filter(|&&(bit, _)| mask & bit != 0)
            .map(|&(_, name)| name.to_owned())
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyFormat {
    Raw,
    Spki,
    Pkcs8,
    Jwk,
}

impl KeyFormat {
    pub fn parse(format: &str) -> Result<Self> {
        match format {
            "raw" => Ok(Self::Raw),
            "spki" => Ok(Self::Spki),
            "pkcs8" => Ok(Self::Pkcs8),
            "jwk" => Ok(Self::Jwk),
            _ => Err(CryptoError::type_error(format!(
                "Invalid KeyFormat '{format}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAlgorithm {
    AesCtr {
        length: u16,
    },
    AesCbc {
        length: u16,
    },
    AesGcm {
        length: u16,
    },
    AesKw {
        length: u16,
    },
    Hmac {
        hash: HashAlg,
        length: u32,
    },
    RsaSsaPkcs1v15 {
        modulus_length: u32,
        public_exponent: Vec<u8>,
        hash: HashAlg,
    },
    RsaPss {
        modulus_length: u32,
        public_exponent: Vec<u8>,
        hash: HashAlg,
    },
    RsaOaep {
        modulus_length: u32,
        public_exponent: Vec<u8>,
        hash: HashAlg,
    },
    Ecdsa {
        named_curve: NamedCurve,
    },
    Ecdh {
        named_curve: NamedCurve,
    },
    Ed25519,
    X25519,
    Pbkdf2,
    Hkdf,
}

impl KeyAlgorithm {
    pub fn name(&self) -> &'static str {
        match self {
            Self::AesCtr { .. } => "AES-CTR",
            Self::AesCbc { .. } => "AES-CBC",
            Self::AesGcm { .. } => "AES-GCM",
            Self::AesKw { .. } => "AES-KW",
            Self::Hmac { .. } => "HMAC",
            Self::RsaSsaPkcs1v15 { .. } => "RSASSA-PKCS1-v1_5",
            Self::RsaPss { .. } => "RSA-PSS",
            Self::RsaOaep { .. } => "RSA-OAEP",
            Self::Ecdsa { .. } => "ECDSA",
            Self::Ecdh { .. } => "ECDH",
            Self::Ed25519 => "Ed25519",
            Self::X25519 => "X25519",
            Self::Pbkdf2 => "PBKDF2",
            Self::Hkdf => "HKDF",
        }
    }

    pub fn rsa_parts(&self) -> Option<(&'static str, u32, Vec<u8>, &'static str)> {
        match self {
            Self::RsaSsaPkcs1v15 {
                modulus_length,
                public_exponent,
                hash,
            } => Some((
                "RSASSA-PKCS1-v1_5",
                *modulus_length,
                public_exponent.clone(),
                hash.canonical_name(),
            )),
            Self::RsaPss {
                modulus_length,
                public_exponent,
                hash,
            } => Some((
                "RSA-PSS",
                *modulus_length,
                public_exponent.clone(),
                hash.canonical_name(),
            )),
            Self::RsaOaep {
                modulus_length,
                public_exponent,
                hash,
            } => Some((
                "RSA-OAEP",
                *modulus_length,
                public_exponent.clone(),
                hash.canonical_name(),
            )),
            _ => None,
        }
    }

    pub fn to_json(&self) -> String {
        match self {
            Self::AesCtr { length }
            | Self::AesCbc { length }
            | Self::AesGcm { length }
            | Self::AesKw { length } => {
                serde_json::json!({ "name": self.name(), "length": length }).to_string()
            }
            Self::Hmac { hash, length } => serde_json::json!({
                "name": "HMAC",
                "hash": { "name": hash.canonical_name() },
                "length": length
            })
            .to_string(),
            Self::Ecdsa { named_curve } | Self::Ecdh { named_curve } => serde_json::json!({
                "name": self.name(),
                "namedCurve": named_curve.canonical_name()
            })
            .to_string(),
            Self::Ed25519 | Self::X25519 | Self::Pbkdf2 | Self::Hkdf => {
                serde_json::json!({ "name": self.name() }).to_string()
            }
            Self::RsaSsaPkcs1v15 { .. } | Self::RsaPss { .. } | Self::RsaOaep { .. } => {
                unreachable!("RSA algorithm uses Record with Uint8Array publicExponent")
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum KeyMaterial {
    Symmetric(Vec<u8>),
    RsaPublic(Box<RsaPublicKey>),
    RsaPrivate(Box<RsaPrivateKey>),
    EcPublic {
        curve: NamedCurve,
        sec1: Vec<u8>,
    },
    EcPrivate {
        curve: NamedCurve,
        scalar: Vec<u8>,
        pub_sec1: Vec<u8>,
    },
    Ed25519Public([u8; 32]),
    Ed25519Private([u8; 32]),
    X25519Public([u8; 32]),
    X25519Private([u8; 32]),
}

#[derive(Clone, Debug)]
pub struct CryptoKey {
    pub key_type: KeyType,
    pub extractable: bool,
    pub algorithm: KeyAlgorithm,
    pub usages: u8,
    pub material: KeyMaterial,
}

impl CryptoKey {
    pub fn into_object(self) -> Object {
        Object::new("CryptoKey", None, self)
    }

    pub fn get(object: &Object) -> Option<&Self> {
        (object.interface() == "CryptoKey")
            .then(|| object.downcast_ref::<Self>())
            .flatten()
    }
}

pub enum GeneratedKey {
    Single(CryptoKey),
    Pair {
        public: CryptoKey,
        private: CryptoKey,
    },
}

pub enum ExportResult {
    Bytes(Vec<u8>),
    Jwk(String),
}

pub enum GenParams {
    AesCtr {
        length: u16,
    },
    AesCbc {
        length: u16,
    },
    AesGcm {
        length: u16,
    },
    AesKw {
        length: u16,
    },
    Hmac {
        hash: HashAlg,
        length: Option<u32>,
    },
    RsaSsaPkcs1v15 {
        modulus_length: u32,
        public_exponent: Vec<u8>,
        hash: HashAlg,
    },
    RsaPss {
        modulus_length: u32,
        public_exponent: Vec<u8>,
        hash: HashAlg,
    },
    RsaOaep {
        modulus_length: u32,
        public_exponent: Vec<u8>,
        hash: HashAlg,
    },
    Ecdsa {
        named_curve: NamedCurve,
    },
    Ecdh {
        named_curve: NamedCurve,
    },
    Ed25519,
    X25519,
}

pub enum ImportParams {
    AesCtr,
    AesCbc,
    AesGcm,
    AesKw,
    Hmac { hash: HashAlg, length: Option<u32> },
    RsaSsaPkcs1v15 { hash: HashAlg },
    RsaPss { hash: HashAlg },
    RsaOaep { hash: HashAlg },
    Ecdsa { named_curve: NamedCurve },
    Ecdh { named_curve: NamedCurve },
    Ed25519,
    X25519,
    Pbkdf2,
    Hkdf,
}

pub enum DeriveKeyTarget {
    AesCtr { length: u16 },
    AesCbc { length: u16 },
    AesGcm { length: u16 },
    AesKw { length: u16 },
    Hmac { hash: HashAlg, length: Option<u32> },
}

pub enum CryptParams {
    AesCtr {
        counter: Vec<u8>,
        length: u8,
    },
    AesCbc {
        iv: Vec<u8>,
    },
    AesGcm {
        iv: Vec<u8>,
        additional_data: Vec<u8>,
        tag_length: u8,
    },
    AesKw,
    RsaOaep {
        label: Vec<u8>,
    },
}

pub enum SignParams {
    Hmac,
    RsaSsaPkcs1v15,
    RsaPss { salt_length: u32 },
    Ecdsa { hash: HashAlg },
    Ed25519,
}

pub enum DeriveParams {
    Pbkdf2 {
        salt: Vec<u8>,
        iterations: u32,
        hash: HashAlg,
    },
    Hkdf {
        hash: HashAlg,
        salt: Vec<u8>,
        info: Vec<u8>,
    },
    Ecdh {
        public: CryptoKey,
    },
    X25519 {
        public: CryptoKey,
    },
}

pub enum ImportKeyData {
    Bytes(Vec<u8>),
    Jwk(Box<JwkInput>),
}

fn check_usage_subset(usages: u8, allowed: u8, require_non_empty: bool) -> Result<()> {
    if usages & !allowed != 0 {
        return Err(CryptoError::syntax(
            "Cannot create a key using the specified key usages.",
        ));
    }
    if require_non_empty && usages == 0 {
        return Err(CryptoError::syntax(
            "Usages cannot be empty when creating a key.",
        ));
    }
    Ok(())
}

pub fn generate_key(params: GenParams, extractable: bool, usages: u8) -> Result<GeneratedKey> {
    match params {
        GenParams::AesCtr { length }
        | GenParams::AesCbc { length }
        | GenParams::AesGcm { length } => {
            check_usage_subset(
                usages,
                usage::ENCRYPT | usage::DECRYPT | usage::WRAP_KEY | usage::UNWRAP_KEY,
                true,
            )?;
            let algo = match params {
                GenParams::AesCtr { .. } => KeyAlgorithm::AesCtr { length },
                GenParams::AesCbc { .. } => KeyAlgorithm::AesCbc { length },
                GenParams::AesGcm { .. } => KeyAlgorithm::AesGcm { length },
                _ => unreachable!(),
            };
            symmetric::generate_aes(algo, length, extractable, usages).map(GeneratedKey::Single)
        }
        GenParams::AesKw { length } => {
            check_usage_subset(usages, usage::WRAP_KEY | usage::UNWRAP_KEY, true)?;
            symmetric::generate_aes(KeyAlgorithm::AesKw { length }, length, extractable, usages)
                .map(GeneratedKey::Single)
        }
        GenParams::Hmac { hash, length } => {
            check_usage_subset(usages, usage::SIGN | usage::VERIFY, true)?;
            symmetric::generate_hmac(hash, length, extractable, usages).map(GeneratedKey::Single)
        }
        GenParams::RsaSsaPkcs1v15 {
            modulus_length,
            public_exponent,
            hash,
        } => {
            check_usage_subset(usages, usage::SIGN | usage::VERIFY, false)?;
            rsa_alg::validate_rsa_params(modulus_length, &public_exponent)?;
            let priv_usages = usages & usage::SIGN;
            if priv_usages == 0 {
                return Err(CryptoError::syntax(
                    "Usages cannot be empty when creating a key.",
                ));
            }
            let pub_usages = usages & usage::VERIFY;
            let (pub_k, priv_k) = rsa_alg::generate_rsa(modulus_length, &public_exponent)?;
            Ok(GeneratedKey::Pair {
                public: CryptoKey {
                    key_type: KeyType::Public,
                    extractable: true,
                    algorithm: KeyAlgorithm::RsaSsaPkcs1v15 {
                        modulus_length,
                        public_exponent: public_exponent.clone(),
                        hash,
                    },
                    usages: pub_usages,
                    material: KeyMaterial::RsaPublic(Box::new(pub_k)),
                },
                private: CryptoKey {
                    key_type: KeyType::Private,
                    extractable,
                    algorithm: KeyAlgorithm::RsaSsaPkcs1v15 {
                        modulus_length,
                        public_exponent,
                        hash,
                    },
                    usages: priv_usages,
                    material: KeyMaterial::RsaPrivate(Box::new(priv_k)),
                },
            })
        }
        GenParams::RsaPss {
            modulus_length,
            public_exponent,
            hash,
        } => {
            check_usage_subset(usages, usage::SIGN | usage::VERIFY, false)?;
            rsa_alg::validate_rsa_params(modulus_length, &public_exponent)?;
            let priv_usages = usages & usage::SIGN;
            if priv_usages == 0 {
                return Err(CryptoError::syntax(
                    "Usages cannot be empty when creating a key.",
                ));
            }
            let pub_usages = usages & usage::VERIFY;
            let (pub_k, priv_k) = rsa_alg::generate_rsa(modulus_length, &public_exponent)?;
            Ok(GeneratedKey::Pair {
                public: CryptoKey {
                    key_type: KeyType::Public,
                    extractable: true,
                    algorithm: KeyAlgorithm::RsaPss {
                        modulus_length,
                        public_exponent: public_exponent.clone(),
                        hash,
                    },
                    usages: pub_usages,
                    material: KeyMaterial::RsaPublic(Box::new(pub_k)),
                },
                private: CryptoKey {
                    key_type: KeyType::Private,
                    extractable,
                    algorithm: KeyAlgorithm::RsaPss {
                        modulus_length,
                        public_exponent,
                        hash,
                    },
                    usages: priv_usages,
                    material: KeyMaterial::RsaPrivate(Box::new(priv_k)),
                },
            })
        }
        GenParams::RsaOaep {
            modulus_length,
            public_exponent,
            hash,
        } => {
            check_usage_subset(
                usages,
                usage::ENCRYPT | usage::DECRYPT | usage::WRAP_KEY | usage::UNWRAP_KEY,
                false,
            )?;
            rsa_alg::validate_rsa_params(modulus_length, &public_exponent)?;
            let priv_usages = usages & (usage::DECRYPT | usage::UNWRAP_KEY);
            if priv_usages == 0 {
                return Err(CryptoError::syntax(
                    "Usages cannot be empty when creating a key.",
                ));
            }
            let pub_usages = usages & (usage::ENCRYPT | usage::WRAP_KEY);
            let (pub_k, priv_k) = rsa_alg::generate_rsa(modulus_length, &public_exponent)?;
            Ok(GeneratedKey::Pair {
                public: CryptoKey {
                    key_type: KeyType::Public,
                    extractable: true,
                    algorithm: KeyAlgorithm::RsaOaep {
                        modulus_length,
                        public_exponent: public_exponent.clone(),
                        hash,
                    },
                    usages: pub_usages,
                    material: KeyMaterial::RsaPublic(Box::new(pub_k)),
                },
                private: CryptoKey {
                    key_type: KeyType::Private,
                    extractable,
                    algorithm: KeyAlgorithm::RsaOaep {
                        modulus_length,
                        public_exponent,
                        hash,
                    },
                    usages: priv_usages,
                    material: KeyMaterial::RsaPrivate(Box::new(priv_k)),
                },
            })
        }
        GenParams::Ecdsa { named_curve } => {
            check_usage_subset(usages, usage::SIGN | usage::VERIFY, false)?;
            let priv_usages = usages & usage::SIGN;
            if priv_usages == 0 {
                return Err(CryptoError::syntax(
                    "Usages cannot be empty when creating a key.",
                ));
            }
            let pub_usages = usages & usage::VERIFY;
            let (pub_sec1, scalar) = ec::generate_ec(named_curve);
            Ok(GeneratedKey::Pair {
                public: CryptoKey {
                    key_type: KeyType::Public,
                    extractable: true,
                    algorithm: KeyAlgorithm::Ecdsa { named_curve },
                    usages: pub_usages,
                    material: KeyMaterial::EcPublic {
                        curve: named_curve,
                        sec1: pub_sec1.clone(),
                    },
                },
                private: CryptoKey {
                    key_type: KeyType::Private,
                    extractable,
                    algorithm: KeyAlgorithm::Ecdsa { named_curve },
                    usages: priv_usages,
                    material: KeyMaterial::EcPrivate {
                        curve: named_curve,
                        scalar,
                        pub_sec1,
                    },
                },
            })
        }
        GenParams::Ecdh { named_curve } => {
            check_usage_subset(usages, usage::DERIVE_KEY | usage::DERIVE_BITS, false)?;
            let priv_usages = usages & (usage::DERIVE_KEY | usage::DERIVE_BITS);
            if priv_usages == 0 {
                return Err(CryptoError::syntax(
                    "Usages cannot be empty when creating a key.",
                ));
            }
            let (pub_sec1, scalar) = ec::generate_ec(named_curve);
            Ok(GeneratedKey::Pair {
                public: CryptoKey {
                    key_type: KeyType::Public,
                    extractable: true,
                    algorithm: KeyAlgorithm::Ecdh { named_curve },
                    usages: 0,
                    material: KeyMaterial::EcPublic {
                        curve: named_curve,
                        sec1: pub_sec1.clone(),
                    },
                },
                private: CryptoKey {
                    key_type: KeyType::Private,
                    extractable,
                    algorithm: KeyAlgorithm::Ecdh { named_curve },
                    usages: priv_usages,
                    material: KeyMaterial::EcPrivate {
                        curve: named_curve,
                        scalar,
                        pub_sec1,
                    },
                },
            })
        }
        GenParams::Ed25519 => {
            check_usage_subset(usages, usage::SIGN | usage::VERIFY, false)?;
            let priv_usages = usages & usage::SIGN;
            if priv_usages == 0 {
                return Err(CryptoError::syntax(
                    "Usages cannot be empty when creating a key.",
                ));
            }
            let pub_usages = usages & usage::VERIFY;
            let (pub_bytes, priv_bytes) = ec::generate_ed25519();
            Ok(GeneratedKey::Pair {
                public: CryptoKey {
                    key_type: KeyType::Public,
                    extractable: true,
                    algorithm: KeyAlgorithm::Ed25519,
                    usages: pub_usages,
                    material: KeyMaterial::Ed25519Public(pub_bytes),
                },
                private: CryptoKey {
                    key_type: KeyType::Private,
                    extractable,
                    algorithm: KeyAlgorithm::Ed25519,
                    usages: priv_usages,
                    material: KeyMaterial::Ed25519Private(priv_bytes),
                },
            })
        }
        GenParams::X25519 => {
            check_usage_subset(usages, usage::DERIVE_KEY | usage::DERIVE_BITS, false)?;
            let priv_usages = usages & (usage::DERIVE_KEY | usage::DERIVE_BITS);
            if priv_usages == 0 {
                return Err(CryptoError::syntax(
                    "Usages cannot be empty when creating a key.",
                ));
            }
            let (pub_bytes, priv_bytes) = ec::generate_x25519();
            Ok(GeneratedKey::Pair {
                public: CryptoKey {
                    key_type: KeyType::Public,
                    extractable: true,
                    algorithm: KeyAlgorithm::X25519,
                    usages: 0,
                    material: KeyMaterial::X25519Public(pub_bytes),
                },
                private: CryptoKey {
                    key_type: KeyType::Private,
                    extractable,
                    algorithm: KeyAlgorithm::X25519,
                    usages: priv_usages,
                    material: KeyMaterial::X25519Private(priv_bytes),
                },
            })
        }
    }
}

pub fn import_key(
    format: KeyFormat,
    data: ImportKeyData,
    params: ImportParams,
    extractable: bool,
    usages: u8,
) -> Result<CryptoKey> {
    if let ImportKeyData::Jwk(ref jwk) = data {
        if format != KeyFormat::Jwk {
            return Err(CryptoError::type_error("JWK keyData requires 'jwk' format"));
        }
        jwk.validate_common(extractable, usages)?;
    } else if format == KeyFormat::Jwk {
        return Err(CryptoError::type_error(
            "BufferSource keyData cannot use 'jwk' format",
        ));
    }

    match params {
        ImportParams::AesCtr
        | ImportParams::AesCbc
        | ImportParams::AesGcm
        | ImportParams::AesKw => {
            let allowed = if matches!(params, ImportParams::AesKw) {
                usage::WRAP_KEY | usage::UNWRAP_KEY
            } else {
                usage::ENCRYPT | usage::DECRYPT | usage::WRAP_KEY | usage::UNWRAP_KEY
            };
            check_usage_subset(usages, allowed, true)?;
            let name = match params {
                ImportParams::AesCtr => "AES-CTR",
                ImportParams::AesCbc => "AES-CBC",
                ImportParams::AesGcm => "AES-GCM",
                ImportParams::AesKw => "AES-KW",
                _ => unreachable!(),
            };
            let raw = match (format, data) {
                (KeyFormat::Raw, ImportKeyData::Bytes(bytes)) => bytes,
                (KeyFormat::Jwk, ImportKeyData::Jwk(jwk)) => jwk::import_oct_jwk(&jwk, Some(name))?,
                _ => return Err(CryptoError::not_supported("Unsupported AES key format")),
            };
            let length = symmetric::validate_aes_raw_len(raw.len())?;
            let algo = match params {
                ImportParams::AesCtr => KeyAlgorithm::AesCtr { length },
                ImportParams::AesCbc => KeyAlgorithm::AesCbc { length },
                ImportParams::AesGcm => KeyAlgorithm::AesGcm { length },
                ImportParams::AesKw => KeyAlgorithm::AesKw { length },
                _ => unreachable!(),
            };
            Ok(CryptoKey {
                key_type: KeyType::Secret,
                extractable,
                algorithm: algo,
                usages,
                material: KeyMaterial::Symmetric(raw),
            })
        }
        ImportParams::Hmac { hash, length } => {
            check_usage_subset(usages, usage::SIGN | usage::VERIFY, true)?;
            let raw = match (format, data) {
                (KeyFormat::Raw, ImportKeyData::Bytes(bytes)) => bytes,
                (KeyFormat::Jwk, ImportKeyData::Jwk(jwk)) => jwk::import_hmac_jwk(&jwk, hash)?,
                _ => return Err(CryptoError::not_supported("Unsupported HMAC key format")),
            };
            let bit_len = symmetric::validate_hmac_raw_len(raw.len(), length)?;
            Ok(CryptoKey {
                key_type: KeyType::Secret,
                extractable,
                algorithm: KeyAlgorithm::Hmac {
                    hash,
                    length: bit_len,
                },
                usages,
                material: KeyMaterial::Symmetric(raw),
            })
        }
        ImportParams::Pbkdf2 | ImportParams::Hkdf => {
            if format != KeyFormat::Raw {
                return Err(CryptoError::not_supported(
                    "Only 'raw' format is supported for key derivation keys",
                ));
            }
            if extractable {
                return Err(CryptoError::syntax("KDF keys cannot be extractable."));
            }
            check_usage_subset(usages, usage::DERIVE_KEY | usage::DERIVE_BITS, true)?;
            let ImportKeyData::Bytes(bytes) = data else {
                unreachable!()
            };
            let algo = match params {
                ImportParams::Pbkdf2 => KeyAlgorithm::Pbkdf2,
                ImportParams::Hkdf => KeyAlgorithm::Hkdf,
                _ => unreachable!(),
            };
            Ok(CryptoKey {
                key_type: KeyType::Secret,
                extractable: false,
                algorithm: algo,
                usages,
                material: KeyMaterial::Symmetric(bytes),
            })
        }
        ImportParams::RsaSsaPkcs1v15 { hash }
        | ImportParams::RsaPss { hash }
        | ImportParams::RsaOaep { hash } => {
            let is_oaep = matches!(params, ImportParams::RsaOaep { .. });
            let (pub_allowed, priv_allowed) = if is_oaep {
                (
                    usage::ENCRYPT | usage::WRAP_KEY,
                    usage::DECRYPT | usage::UNWRAP_KEY,
                )
            } else {
                (usage::VERIFY, usage::SIGN)
            };
            let expected_alg = match params {
                ImportParams::RsaSsaPkcs1v15 { .. } => rsa_alg::RsaKind::Pkcs1v15,
                ImportParams::RsaPss { .. } => rsa_alg::RsaKind::Pss,
                ImportParams::RsaOaep { .. } => rsa_alg::RsaKind::Oaep,
                _ => unreachable!(),
            };
            let (key_type, modulus_length, public_exponent, material) = match (format, data) {
                (KeyFormat::Spki, ImportKeyData::Bytes(bytes)) => {
                    check_usage_subset(usages, pub_allowed, false)?;
                    let (pk, mod_len, exp) = rsa_alg::import_spki(&bytes)?;
                    (
                        KeyType::Public,
                        mod_len,
                        exp,
                        KeyMaterial::RsaPublic(Box::new(pk)),
                    )
                }
                (KeyFormat::Pkcs8, ImportKeyData::Bytes(bytes)) => {
                    check_usage_subset(usages, priv_allowed, true)?;
                    let (sk, mod_len, exp) = rsa_alg::import_pkcs8(&bytes)?;
                    (
                        KeyType::Private,
                        mod_len,
                        exp,
                        KeyMaterial::RsaPrivate(Box::new(sk)),
                    )
                }
                (KeyFormat::Jwk, ImportKeyData::Jwk(jwk)) => {
                    let (is_priv, mod_len, exp, mat) =
                        rsa_alg::import_jwk(&jwk, expected_alg, hash)?;
                    if is_priv {
                        check_usage_subset(usages, priv_allowed, true)?;
                        (KeyType::Private, mod_len, exp, mat)
                    } else {
                        check_usage_subset(usages, pub_allowed, false)?;
                        (KeyType::Public, mod_len, exp, mat)
                    }
                }
                _ => return Err(CryptoError::not_supported("Unsupported RSA key format")),
            };
            let algorithm = match expected_alg {
                rsa_alg::RsaKind::Pkcs1v15 => KeyAlgorithm::RsaSsaPkcs1v15 {
                    modulus_length,
                    public_exponent,
                    hash,
                },
                rsa_alg::RsaKind::Pss => KeyAlgorithm::RsaPss {
                    modulus_length,
                    public_exponent,
                    hash,
                },
                rsa_alg::RsaKind::Oaep => KeyAlgorithm::RsaOaep {
                    modulus_length,
                    public_exponent,
                    hash,
                },
            };
            Ok(CryptoKey {
                key_type,
                extractable,
                algorithm,
                usages,
                material,
            })
        }
        ImportParams::Ecdsa { named_curve } | ImportParams::Ecdh { named_curve } => {
            let is_ecdh = matches!(params, ImportParams::Ecdh { .. });
            let (pub_allowed, priv_allowed, pub_req_non_empty) = if is_ecdh {
                (0u8, usage::DERIVE_KEY | usage::DERIVE_BITS, false)
            } else {
                (usage::VERIFY, usage::SIGN, false)
            };
            let (key_type, material) = match (format, data) {
                (KeyFormat::Raw, ImportKeyData::Bytes(bytes)) => {
                    check_usage_subset(usages, pub_allowed, pub_req_non_empty)?;
                    let sec1 = ec::import_ec_raw(named_curve, &bytes)?;
                    (
                        KeyType::Public,
                        KeyMaterial::EcPublic {
                            curve: named_curve,
                            sec1,
                        },
                    )
                }
                (KeyFormat::Spki, ImportKeyData::Bytes(bytes)) => {
                    check_usage_subset(usages, pub_allowed, pub_req_non_empty)?;
                    let sec1 = ec::import_ec_spki(named_curve, &bytes)?;
                    (
                        KeyType::Public,
                        KeyMaterial::EcPublic {
                            curve: named_curve,
                            sec1,
                        },
                    )
                }
                (KeyFormat::Pkcs8, ImportKeyData::Bytes(bytes)) => {
                    check_usage_subset(usages, priv_allowed, true)?;
                    let (scalar, pub_sec1) = ec::import_ec_pkcs8(named_curve, &bytes)?;
                    (
                        KeyType::Private,
                        KeyMaterial::EcPrivate {
                            curve: named_curve,
                            scalar,
                            pub_sec1,
                        },
                    )
                }
                (KeyFormat::Jwk, ImportKeyData::Jwk(jwk)) => {
                    let mat = ec::import_ec_jwk(named_curve, &jwk)?;
                    match mat {
                        KeyMaterial::EcPrivate { .. } => {
                            check_usage_subset(usages, priv_allowed, true)?;
                            (KeyType::Private, mat)
                        }
                        KeyMaterial::EcPublic { .. } => {
                            check_usage_subset(usages, pub_allowed, pub_req_non_empty)?;
                            (KeyType::Public, mat)
                        }
                        _ => unreachable!(),
                    }
                }
                _ => return Err(CryptoError::not_supported("Unsupported key format")),
            };
            let algorithm = if is_ecdh {
                KeyAlgorithm::Ecdh { named_curve }
            } else {
                KeyAlgorithm::Ecdsa { named_curve }
            };
            Ok(CryptoKey {
                key_type,
                extractable,
                algorithm,
                usages,
                material,
            })
        }
        ImportParams::Ed25519 => {
            let (key_type, material) = match (format, data) {
                (KeyFormat::Raw, ImportKeyData::Bytes(bytes)) => {
                    check_usage_subset(usages, usage::VERIFY, false)?;
                    let pub_b = ec::import_ed25519_raw(&bytes)?;
                    (KeyType::Public, KeyMaterial::Ed25519Public(pub_b))
                }
                (KeyFormat::Spki, ImportKeyData::Bytes(bytes)) => {
                    check_usage_subset(usages, usage::VERIFY, false)?;
                    let pub_b = ec::import_ed25519_spki(&bytes)?;
                    (KeyType::Public, KeyMaterial::Ed25519Public(pub_b))
                }
                (KeyFormat::Pkcs8, ImportKeyData::Bytes(bytes)) => {
                    check_usage_subset(usages, usage::SIGN, true)?;
                    let priv_b = ec::import_ed25519_pkcs8(&bytes)?;
                    (KeyType::Private, KeyMaterial::Ed25519Private(priv_b))
                }
                (KeyFormat::Jwk, ImportKeyData::Jwk(jwk)) => {
                    let mat = ec::import_ed25519_jwk(&jwk)?;
                    match mat {
                        KeyMaterial::Ed25519Private(_) => {
                            check_usage_subset(usages, usage::SIGN, true)?;
                            (KeyType::Private, mat)
                        }
                        KeyMaterial::Ed25519Public(_) => {
                            check_usage_subset(usages, usage::VERIFY, false)?;
                            (KeyType::Public, mat)
                        }
                        _ => unreachable!(),
                    }
                }
                _ => return Err(CryptoError::not_supported("Unsupported key format")),
            };
            Ok(CryptoKey {
                key_type,
                extractable,
                algorithm: KeyAlgorithm::Ed25519,
                usages,
                material,
            })
        }
        ImportParams::X25519 => {
            let (key_type, material) = match (format, data) {
                (KeyFormat::Raw, ImportKeyData::Bytes(bytes)) => {
                    check_usage_subset(usages, 0, false)?;
                    let pub_b = ec::import_x25519_raw(&bytes)?;
                    (KeyType::Public, KeyMaterial::X25519Public(pub_b))
                }
                (KeyFormat::Spki, ImportKeyData::Bytes(bytes)) => {
                    check_usage_subset(usages, 0, false)?;
                    let pub_b = ec::import_x25519_spki(&bytes)?;
                    (KeyType::Public, KeyMaterial::X25519Public(pub_b))
                }
                (KeyFormat::Pkcs8, ImportKeyData::Bytes(bytes)) => {
                    check_usage_subset(usages, usage::DERIVE_KEY | usage::DERIVE_BITS, true)?;
                    let priv_b = ec::import_x25519_pkcs8(&bytes)?;
                    (KeyType::Private, KeyMaterial::X25519Private(priv_b))
                }
                (KeyFormat::Jwk, ImportKeyData::Jwk(jwk)) => {
                    let mat = ec::import_x25519_jwk(&jwk)?;
                    match mat {
                        KeyMaterial::X25519Private(_) => {
                            check_usage_subset(
                                usages,
                                usage::DERIVE_KEY | usage::DERIVE_BITS,
                                true,
                            )?;
                            (KeyType::Private, mat)
                        }
                        KeyMaterial::X25519Public(_) => {
                            check_usage_subset(usages, 0, false)?;
                            (KeyType::Public, mat)
                        }
                        _ => unreachable!(),
                    }
                }
                _ => return Err(CryptoError::not_supported("Unsupported key format")),
            };
            Ok(CryptoKey {
                key_type,
                extractable,
                algorithm: KeyAlgorithm::X25519,
                usages,
                material,
            })
        }
    }
}

pub fn export_key(format: KeyFormat, key: &CryptoKey) -> Result<ExportResult> {
    if !key.extractable {
        return Err(CryptoError::invalid_access("key is not extractable"));
    }
    export_key_unchecked(format, key)
}

fn export_key_unchecked(format: KeyFormat, key: &CryptoKey) -> Result<ExportResult> {
    match (&key.material, format) {
        (KeyMaterial::Symmetric(bytes), KeyFormat::Raw) => Ok(ExportResult::Bytes(bytes.clone())),
        (KeyMaterial::Symmetric(bytes), KeyFormat::Jwk) => {
            Ok(ExportResult::Jwk(jwk::export_symmetric_jwk(key, bytes)?))
        }
        (KeyMaterial::RsaPublic(pk), KeyFormat::Spki) => {
            rsa_alg::export_spki(pk).map(ExportResult::Bytes)
        }
        (KeyMaterial::RsaPrivate(sk), KeyFormat::Pkcs8) => {
            rsa_alg::export_pkcs8(sk).map(ExportResult::Bytes)
        }
        (KeyMaterial::RsaPublic(pk), KeyFormat::Jwk) => {
            Ok(ExportResult::Jwk(rsa_alg::export_pub_jwk(key, pk)))
        }
        (KeyMaterial::RsaPrivate(sk), KeyFormat::Jwk) => {
            Ok(ExportResult::Jwk(rsa_alg::export_priv_jwk(key, sk)))
        }
        (KeyMaterial::EcPublic { sec1, .. }, KeyFormat::Raw) => {
            Ok(ExportResult::Bytes(sec1.clone()))
        }
        (KeyMaterial::EcPublic { curve, sec1 }, KeyFormat::Spki) => {
            ec::export_ec_spki(*curve, sec1).map(ExportResult::Bytes)
        }
        (
            KeyMaterial::EcPrivate {
                curve,
                scalar,
                pub_sec1,
            },
            KeyFormat::Pkcs8,
        ) => ec::export_ec_pkcs8(*curve, scalar, pub_sec1).map(ExportResult::Bytes),
        (KeyMaterial::EcPublic { curve, sec1 }, KeyFormat::Jwk) => {
            Ok(ExportResult::Jwk(ec::export_ec_pub_jwk(key, *curve, sec1)))
        }
        (
            KeyMaterial::EcPrivate {
                curve,
                scalar,
                pub_sec1,
            },
            KeyFormat::Jwk,
        ) => Ok(ExportResult::Jwk(ec::export_ec_priv_jwk(
            key, *curve, scalar, pub_sec1,
        ))),
        (KeyMaterial::Ed25519Public(pub_b), KeyFormat::Raw) => {
            Ok(ExportResult::Bytes(pub_b.to_vec()))
        }
        (KeyMaterial::Ed25519Public(pub_b), KeyFormat::Spki) => {
            Ok(ExportResult::Bytes(ec::export_ed25519_spki(pub_b)))
        }
        (KeyMaterial::Ed25519Private(priv_b), KeyFormat::Pkcs8) => {
            Ok(ExportResult::Bytes(ec::export_ed25519_pkcs8(priv_b)))
        }
        (KeyMaterial::Ed25519Public(pub_b), KeyFormat::Jwk) => {
            Ok(ExportResult::Jwk(ec::export_ed25519_pub_jwk(key, pub_b)))
        }
        (KeyMaterial::Ed25519Private(priv_b), KeyFormat::Jwk) => {
            Ok(ExportResult::Jwk(ec::export_ed25519_priv_jwk(key, priv_b)))
        }
        (KeyMaterial::X25519Public(pub_b), KeyFormat::Raw) => {
            Ok(ExportResult::Bytes(pub_b.to_vec()))
        }
        (KeyMaterial::X25519Public(pub_b), KeyFormat::Spki) => {
            Ok(ExportResult::Bytes(ec::export_x25519_spki(pub_b)))
        }
        (KeyMaterial::X25519Private(priv_b), KeyFormat::Pkcs8) => {
            Ok(ExportResult::Bytes(ec::export_x25519_pkcs8(priv_b)))
        }
        (KeyMaterial::X25519Public(pub_b), KeyFormat::Jwk) => {
            Ok(ExportResult::Jwk(ec::export_x25519_pub_jwk(key, pub_b)))
        }
        (KeyMaterial::X25519Private(priv_b), KeyFormat::Jwk) => {
            Ok(ExportResult::Jwk(ec::export_x25519_priv_jwk(key, priv_b)))
        }
        _ => Err(CryptoError::invalid_access(
            "Key type does not support the requested export format",
        )),
    }
}

pub fn encrypt(params: &CryptParams, key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>> {
    if key.usages & usage::ENCRYPT == 0 {
        return Err(CryptoError::invalid_access("key does not match operation"));
    }
    encrypt_raw(params, key, data, false)
}

pub fn decrypt(params: &CryptParams, key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>> {
    if key.usages & usage::DECRYPT == 0 {
        return Err(CryptoError::invalid_access("key does not match operation"));
    }
    decrypt_raw(params, key, data, false)
}

fn encrypt_raw(
    params: &CryptParams,
    key: &CryptoKey,
    data: &[u8],
    allow_kw: bool,
) -> Result<Vec<u8>> {
    match (params, &key.algorithm, &key.material) {
        (
            CryptParams::AesCtr { counter, length },
            KeyAlgorithm::AesCtr { .. },
            KeyMaterial::Symmetric(raw),
        ) => symmetric::aes_ctr(raw, counter, *length, data),
        (CryptParams::AesCbc { iv }, KeyAlgorithm::AesCbc { .. }, KeyMaterial::Symmetric(raw)) => {
            symmetric::aes_cbc_encrypt(raw, iv, data)
        }
        (
            CryptParams::AesGcm {
                iv,
                additional_data,
                tag_length,
            },
            KeyAlgorithm::AesGcm { .. },
            KeyMaterial::Symmetric(raw),
        ) => symmetric::aes_gcm_encrypt(raw, iv, additional_data, *tag_length, data),
        (CryptParams::AesKw, KeyAlgorithm::AesKw { .. }, KeyMaterial::Symmetric(raw))
            if allow_kw =>
        {
            symmetric::aes_kw_wrap(raw, data)
        }
        (
            CryptParams::RsaOaep { label },
            KeyAlgorithm::RsaOaep { hash, .. },
            KeyMaterial::RsaPublic(pk),
        ) => rsa_alg::oaep_encrypt(pk, *hash, label, data),
        _ => Err(CryptoError::invalid_access(
            "key algorithm does not match operation",
        )),
    }
}

fn decrypt_raw(
    params: &CryptParams,
    key: &CryptoKey,
    data: &[u8],
    allow_kw: bool,
) -> Result<Vec<u8>> {
    match (params, &key.algorithm, &key.material) {
        (
            CryptParams::AesCtr { counter, length },
            KeyAlgorithm::AesCtr { .. },
            KeyMaterial::Symmetric(raw),
        ) => symmetric::aes_ctr(raw, counter, *length, data),
        (CryptParams::AesCbc { iv }, KeyAlgorithm::AesCbc { .. }, KeyMaterial::Symmetric(raw)) => {
            symmetric::aes_cbc_decrypt(raw, iv, data)
        }
        (
            CryptParams::AesGcm {
                iv,
                additional_data,
                tag_length,
            },
            KeyAlgorithm::AesGcm { .. },
            KeyMaterial::Symmetric(raw),
        ) => symmetric::aes_gcm_decrypt(raw, iv, additional_data, *tag_length, data),
        (CryptParams::AesKw, KeyAlgorithm::AesKw { .. }, KeyMaterial::Symmetric(raw))
            if allow_kw =>
        {
            symmetric::aes_kw_unwrap(raw, data)
        }
        (
            CryptParams::RsaOaep { label },
            KeyAlgorithm::RsaOaep { hash, .. },
            KeyMaterial::RsaPrivate(sk),
        ) => rsa_alg::oaep_decrypt(sk, *hash, label, data),
        _ => Err(CryptoError::invalid_access(
            "key algorithm does not match operation",
        )),
    }
}

pub fn sign(params: &SignParams, key: &CryptoKey, data: &[u8]) -> Result<Vec<u8>> {
    if key.usages & usage::SIGN == 0 {
        return Err(CryptoError::invalid_access("key does not match operation"));
    }
    match (params, &key.algorithm, &key.material) {
        (SignParams::Hmac, KeyAlgorithm::Hmac { hash, .. }, KeyMaterial::Symmetric(raw)) => {
            Ok(symmetric::hmac_sign(*hash, raw, data))
        }
        (
            SignParams::RsaSsaPkcs1v15,
            KeyAlgorithm::RsaSsaPkcs1v15 { hash, .. },
            KeyMaterial::RsaPrivate(sk),
        ) => rsa_alg::pkcs1v15_sign(sk, *hash, data),
        (
            SignParams::RsaPss { salt_length },
            KeyAlgorithm::RsaPss { hash, .. },
            KeyMaterial::RsaPrivate(sk),
        ) => rsa_alg::pss_sign(sk, *hash, *salt_length, data),
        (
            SignParams::Ecdsa { hash },
            KeyAlgorithm::Ecdsa { named_curve },
            KeyMaterial::EcPrivate { curve, scalar, .. },
        ) if curve == named_curve => ec::ecdsa_sign(*curve, *hash, scalar, data),
        (SignParams::Ed25519, KeyAlgorithm::Ed25519, KeyMaterial::Ed25519Private(priv_b)) => {
            Ok(ec::ed25519_sign(priv_b, data))
        }
        _ => Err(CryptoError::invalid_access(
            "key algorithm does not match operation",
        )),
    }
}

pub fn verify(params: &SignParams, key: &CryptoKey, signature: &[u8], data: &[u8]) -> Result<bool> {
    if key.usages & usage::VERIFY == 0 {
        return Err(CryptoError::invalid_access("key does not match operation"));
    }
    match (params, &key.algorithm, &key.material) {
        (SignParams::Hmac, KeyAlgorithm::Hmac { hash, .. }, KeyMaterial::Symmetric(raw)) => {
            Ok(symmetric::hmac_verify(*hash, raw, signature, data))
        }
        (
            SignParams::RsaSsaPkcs1v15,
            KeyAlgorithm::RsaSsaPkcs1v15 { hash, .. },
            KeyMaterial::RsaPublic(pk),
        ) => Ok(rsa_alg::pkcs1v15_verify(pk, *hash, signature, data)),
        (
            SignParams::RsaPss { salt_length },
            KeyAlgorithm::RsaPss { hash, .. },
            KeyMaterial::RsaPublic(pk),
        ) => Ok(rsa_alg::pss_verify(
            pk,
            *hash,
            *salt_length,
            signature,
            data,
        )),
        (
            SignParams::Ecdsa { hash },
            KeyAlgorithm::Ecdsa { named_curve },
            KeyMaterial::EcPublic { curve, sec1 },
        ) if curve == named_curve => Ok(ec::ecdsa_verify(*curve, *hash, sec1, signature, data)),
        (SignParams::Ed25519, KeyAlgorithm::Ed25519, KeyMaterial::Ed25519Public(pub_b)) => {
            Ok(ec::ed25519_verify(pub_b, signature, data))
        }
        _ => Err(CryptoError::invalid_access(
            "key algorithm does not match operation",
        )),
    }
}

pub fn derive_bits(
    params: &DeriveParams,
    base_key: &CryptoKey,
    length: Option<u32>,
) -> Result<Vec<u8>> {
    if base_key.usages & usage::DERIVE_BITS == 0 {
        return Err(CryptoError::invalid_access("key does not match operation"));
    }
    derive_bits_raw(params, base_key, length)
}

fn derive_bits_raw(
    params: &DeriveParams,
    base_key: &CryptoKey,
    length: Option<u32>,
) -> Result<Vec<u8>> {
    match (params, &base_key.algorithm, &base_key.material) {
        (
            DeriveParams::Pbkdf2 {
                salt,
                iterations,
                hash,
            },
            KeyAlgorithm::Pbkdf2,
            KeyMaterial::Symmetric(raw),
        ) => symmetric::pbkdf2_derive(*hash, raw, salt, *iterations, length),
        (
            DeriveParams::Hkdf { hash, salt, info },
            KeyAlgorithm::Hkdf,
            KeyMaterial::Symmetric(raw),
        ) => symmetric::hkdf_derive(*hash, raw, salt, info, length),
        (
            DeriveParams::Ecdh { public },
            KeyAlgorithm::Ecdh { named_curve },
            KeyMaterial::EcPrivate { curve, scalar, .. },
        ) if curve == named_curve => {
            let KeyMaterial::EcPublic {
                curve: pub_curve,
                sec1,
            } = &public.material
            else {
                return Err(CryptoError::invalid_access("Expected an ECDH public key"));
            };
            if public.algorithm
                != (KeyAlgorithm::Ecdh {
                    named_curve: *curve,
                })
                || pub_curve != curve
            {
                return Err(CryptoError::invalid_access(
                    "The ECDH public key curve does not match the private key",
                ));
            }
            ec::ecdh_derive(*curve, scalar, sec1, length)
        }
        (
            DeriveParams::X25519 { public },
            KeyAlgorithm::X25519,
            KeyMaterial::X25519Private(priv_b),
        ) => {
            let KeyMaterial::X25519Public(pub_b) = &public.material else {
                return Err(CryptoError::invalid_access("Expected an X25519 public key"));
            };
            if public.algorithm != KeyAlgorithm::X25519 {
                return Err(CryptoError::invalid_access("Expected an X25519 public key"));
            }
            ec::x25519_derive(priv_b, pub_b, length)
        }
        _ => Err(CryptoError::invalid_access(
            "key algorithm does not match operation",
        )),
    }
}

pub fn derive_key(
    params: &DeriveParams,
    base_key: &CryptoKey,
    target: DeriveKeyTarget,
    extractable: bool,
    usages: u8,
) -> Result<CryptoKey> {
    if base_key.usages & usage::DERIVE_KEY == 0 {
        return Err(CryptoError::invalid_access("key does not match operation"));
    }
    let (bit_len, import_params) = match target {
        DeriveKeyTarget::AesCtr { length } => {
            let len = symmetric::validate_aes_bit_len(length)?;
            (u32::from(len), ImportParams::AesCtr)
        }
        DeriveKeyTarget::AesCbc { length } => {
            let len = symmetric::validate_aes_bit_len(length)?;
            (u32::from(len), ImportParams::AesCbc)
        }
        DeriveKeyTarget::AesGcm { length } => {
            let len = symmetric::validate_aes_bit_len(length)?;
            (u32::from(len), ImportParams::AesGcm)
        }
        DeriveKeyTarget::AesKw { length } => {
            let len = symmetric::validate_aes_bit_len(length)?;
            (u32::from(len), ImportParams::AesKw)
        }
        DeriveKeyTarget::Hmac { hash, length } => {
            let len = length.unwrap_or_else(|| hash.block_size_bits());
            if len == 0 {
                return Err(CryptoError::operation("HMAC key length cannot be 0"));
            }
            (
                len,
                ImportParams::Hmac {
                    hash,
                    length: Some(len),
                },
            )
        }
    };
    let derived = derive_bits_raw(params, base_key, Some(bit_len))?;
    import_key(
        KeyFormat::Raw,
        ImportKeyData::Bytes(derived),
        import_params,
        extractable,
        usages,
    )
}

pub fn wrap_key(
    format: KeyFormat,
    key: &CryptoKey,
    wrapping_key: &CryptoKey,
    wrap_params: &CryptParams,
) -> Result<Vec<u8>> {
    if wrapping_key.usages & usage::WRAP_KEY == 0 {
        return Err(CryptoError::invalid_access(
            "wrappingKey does not have wrapKey usage",
        ));
    }
    if !key.extractable {
        return Err(CryptoError::invalid_access("key is not extractable"));
    }
    let payload = match export_key_unchecked(format, key)? {
        ExportResult::Bytes(bytes) => bytes,
        ExportResult::Jwk(json) => json.into_bytes(),
    };
    encrypt_raw(wrap_params, wrapping_key, &payload, true)
}

pub fn unwrap_key(
    format: KeyFormat,
    wrapped_key: &[u8],
    unwrapping_key: &CryptoKey,
    unwrap_params: &CryptParams,
    unwrapped_params: ImportParams,
    extractable: bool,
    usages: u8,
) -> Result<CryptoKey> {
    if unwrapping_key.usages & usage::UNWRAP_KEY == 0 {
        return Err(CryptoError::invalid_access(
            "unwrappingKey does not have unwrapKey usage",
        ));
    }
    let plaintext = decrypt_raw(unwrap_params, unwrapping_key, wrapped_key, true)?;
    let key_data = if format == KeyFormat::Jwk {
        let text = std::str::from_utf8(&plaintext)
            .map_err(|_| CryptoError::data("Unwrapped JWK is not valid UTF-8"))?;
        let jwk = jwk::parse_jwk_json(text)?;
        ImportKeyData::Jwk(Box::new(jwk))
    } else {
        ImportKeyData::Bytes(plaintext)
    };
    import_key(format, key_data, unwrapped_params, extractable, usages)
}
