//! Per-Realm Crypto / SubtleCrypto / CryptoKey wrappers and Web Crypto execution.
use crate::bridge::arguments::{
    Action, Arg, DomException, Input, Inputs, Object, Return, Session, TypedArrayKind,
    result::{Read, RecordField},
};
use crate::runtime::objects::Cleanup;
use Input::*;
use pyv8c_web::primitives::{
    binary::Blob,
    crypto::{
        self, CryptParams, CryptoError, CryptoKey, DeriveKeyTarget, DeriveParams, ExportResult,
        GenParams, GeneratedKey, HashAlg, ImportKeyData, ImportParams, JwkInput, KeyFormat,
        NamedCurve, SignParams, usage,
    },
};
use std::collections::HashMap;

const MAX_RANDOM_BYTES: usize = 65_536;
const BUF_SOURCE: Input = Union(&[Buffer, View]);
const HASH_ALG: Input = Union(&[ObjectFields(&[("name", Optional(&Text, None))]), Text]);

const GEN_ALG: Input = Union(&[
    ObjectFields(&[
        ("name", Optional(&Text, None)),
        ("length", Optional(&Double, None)),
        ("hash", Optional(&HASH_ALG, None)),
        ("modulusLength", Optional(&Double, None)),
        (
            "publicExponent",
            Optional(&TypedView(TypedArrayKind::Uint8, false), None),
        ),
        ("namedCurve", Optional(&Text, None)),
    ]),
    Text,
]);

const IMPORT_ALG: Input = Union(&[
    ObjectFields(&[
        ("name", Optional(&Text, None)),
        ("length", Optional(&Double, None)),
        ("hash", Optional(&HASH_ALG, None)),
        ("namedCurve", Optional(&Text, None)),
    ]),
    Text,
]);

const CRYPT_ALG: Input = Union(&[
    ObjectFields(&[
        ("name", Optional(&Text, None)),
        ("counter", Optional(&BUF_SOURCE, None)),
        ("length", Optional(&Double, None)),
        ("iv", Optional(&BUF_SOURCE, None)),
        ("additionalData", Optional(&BUF_SOURCE, None)),
        ("tagLength", Optional(&Double, None)),
        ("label", Optional(&BUF_SOURCE, None)),
    ]),
    Text,
]);

const SIGN_ALG: Input = Union(&[
    ObjectFields(&[
        ("name", Optional(&Text, None)),
        ("hash", Optional(&HASH_ALG, None)),
        ("saltLength", Optional(&Double, None)),
    ]),
    Text,
]);

const DERIVE_ALG: Input = Union(&[
    ObjectFields(&[
        ("name", Optional(&Text, None)),
        ("salt", Optional(&BUF_SOURCE, None)),
        ("iterations", Optional(&Double, None)),
        ("hash", Optional(&HASH_ALG, None)),
        ("info", Optional(&BUF_SOURCE, None)),
        ("public", Optional(&Native("CryptoKey"), None)),
    ]),
    Text,
]);

const RSA_OTHER_PRIME: Input = RequiredSubsetDictionary(
    "RsaOtherPrimesInfo",
    &[
        ("d", Optional(&Text, None)),
        ("r", Optional(&Text, None)),
        ("t", Optional(&Text, None)),
    ],
);

const JWK_FIELDS: [(&str, Input); 18] = [
    ("alg", Optional(&Text, None)),
    ("crv", Optional(&Text, None)),
    ("d", Optional(&Text, None)),
    ("dp", Optional(&Text, None)),
    ("dq", Optional(&Text, None)),
    ("e", Optional(&Text, None)),
    ("ext", Optional(&Boolean, None)),
    ("k", Optional(&Text, None)),
    ("key_ops", Optional(&Sequence(&Text), None)),
    ("kty", Optional(&Text, None)),
    ("n", Optional(&Text, None)),
    ("oth", Optional(&Sequence(&RSA_OTHER_PRIME), None)),
    ("p", Optional(&Text, None)),
    ("q", Optional(&Text, None)),
    ("qi", Optional(&Text, None)),
    ("use", Optional(&Text, None)),
    ("x", Optional(&Text, None)),
    ("y", Optional(&Text, None)),
];

const JWK_DICT: Input = RequiredSubsetDictionary("JsonWebKey", &JWK_FIELDS);

#[derive(Default)]
pub(crate) struct State {
    by_realm: HashMap<u32, (u64, Option<u64>)>,
    owners: HashMap<u64, u32>,
}

impl State {
    pub(crate) fn release(&mut self, handle: u64) {
        if let Some(realm) = self.owners.remove(&handle)
            && let Some((crypto_id, subtle_id)) = self.by_realm.get_mut(&realm)
        {
            if *crypto_id == handle {
                *crypto_id = 0;
            }
            if *subtle_id == Some(handle) {
                *subtle_id = None;
            }
            if *crypto_id == 0 && subtle_id.is_none() {
                self.by_realm.remove(&realm);
            }
        }
    }

    pub(crate) fn retire(&mut self, realm: u32) {
        if let Some((crypto_id, subtle_id)) = self.by_realm.remove(&realm) {
            self.owners.remove(&crypto_id);
            if let Some(id) = subtle_id {
                self.owners.remove(&id);
            }
        }
    }
}

pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<Inputs> {
    use Action::*;
    Some(match (owner, key, action) {
        ("Window" | "WorkerGlobalScope", "crypto", Get)
        | ("Crypto", "subtle", Get)
        | ("Crypto", "randomUUID", Method)
        | ("CryptoKey", "type" | "extractable" | "algorithm" | "usages", Get) => &[],
        ("Crypto", "getRandomValues", Method) => &[MutableView],
        ("SubtleCrypto", "digest", Method) => &[HASH_ALG, BUF_SOURCE],
        ("SubtleCrypto", "generateKey", Method) => &[GEN_ALG, Boolean, Sequence(&Text)],
        ("SubtleCrypto", "importKey", Method) => &[
            Text,
            Union(&[BUF_SOURCE, JWK_DICT]),
            IMPORT_ALG,
            Boolean,
            Sequence(&Text),
        ],
        ("SubtleCrypto", "exportKey", Method) => &[Text, Native("CryptoKey")],
        ("SubtleCrypto", "sign", Method) => &[SIGN_ALG, Native("CryptoKey"), BUF_SOURCE],
        ("SubtleCrypto", "verify", Method) => {
            &[SIGN_ALG, Native("CryptoKey"), BUF_SOURCE, BUF_SOURCE]
        }
        ("SubtleCrypto", "encrypt" | "decrypt", Method) => {
            &[CRYPT_ALG, Native("CryptoKey"), BUF_SOURCE]
        }
        ("SubtleCrypto", "deriveBits", Method) => &[
            DERIVE_ALG,
            Native("CryptoKey"),
            Optional(&Nullable(&Unsigned), Some("null")),
        ],
        ("SubtleCrypto", "deriveKey", Method) => &[
            DERIVE_ALG,
            Native("CryptoKey"),
            IMPORT_ALG,
            Boolean,
            Sequence(&Text),
        ],
        ("SubtleCrypto", "wrapKey", Method) => {
            &[Text, Native("CryptoKey"), Native("CryptoKey"), CRYPT_ALG]
        }
        ("SubtleCrypto", "unwrapKey", Method) => &[
            Text,
            BUF_SOURCE,
            Native("CryptoKey"),
            CRYPT_ALG,
            IMPORT_ALG,
            Boolean,
            Sequence(&Text),
        ],
        _ => return None,
    })
}

struct ArgCursor<'a> {
    args: &'a [Arg<'a>],
    pos: usize,
}

impl<'a> ArgCursor<'a> {
    fn new(args: &'a [Arg<'a>]) -> Self {
        Self { args, pos: 0 }
    }

    fn next(&mut self) -> Option<&'a Arg<'a>> {
        let arg = self.args.get(self.pos)?;
        self.pos += 1;
        Some(arg)
    }

    fn take_group(&mut self) -> Result<ArgCursor<'a>, CryptoError> {
        let Some(Arg::Group(count)) = self.next() else {
            return Err(CryptoError::type_error("Expected dictionary or sequence"));
        };
        let end = self
            .pos
            .checked_add(*count)
            .ok_or_else(|| CryptoError::type_error("Invalid argument group"))?;
        let slice = self
            .args
            .get(self.pos..end)
            .ok_or_else(|| CryptoError::type_error("Truncated argument group"))?;
        self.pos = end;
        Ok(ArgCursor::new(slice))
    }

    fn take_text_opt(&mut self) -> Result<Option<String>, CryptoError> {
        match self.next() {
            Some(Arg::Missing | Arg::ExplicitUndefined) => Ok(None),
            Some(Arg::Text(u)) => Ok(Some(String::from_utf16_lossy(u))),
            _ => Err(CryptoError::type_error("Expected string")),
        }
    }

    fn take_bool_opt(&mut self) -> Result<Option<bool>, CryptoError> {
        match self.next() {
            Some(Arg::Missing | Arg::ExplicitUndefined) => Ok(None),
            Some(Arg::Boolean(b)) => Ok(Some(*b)),
            _ => Err(CryptoError::type_error("Expected boolean")),
        }
    }

    fn take_num_opt(&mut self) -> Result<Option<f64>, CryptoError> {
        match self.next() {
            Some(Arg::Missing | Arg::ExplicitUndefined) => Ok(None),
            Some(Arg::Number(n)) => Ok(Some(*n)),
            _ => Err(CryptoError::type_error("Expected number")),
        }
    }

    fn take_bytes_opt(&mut self) -> Result<Option<Vec<u8>>, CryptoError> {
        match self.next() {
            Some(Arg::Missing | Arg::ExplicitUndefined) => Ok(None),
            Some(Arg::Bytes(b)) => Ok(Some(b.to_vec())),
            _ => Err(CryptoError::type_error("Expected BufferSource")),
        }
    }

    fn take_handle_opt(&mut self) -> Result<Option<u64>, CryptoError> {
        match self.next() {
            Some(Arg::Missing | Arg::ExplicitUndefined) => Ok(None),
            Some(Arg::Handle(h)) => Ok(Some(*h)),
            _ => Err(CryptoError::type_error("Expected CryptoKey")),
        }
    }

    fn take_string_seq(&mut self) -> Result<Vec<String>, CryptoError> {
        let mut group = self.take_group()?;
        let mut out = Vec::new();
        while group.pos < group.args.len() {
            match group.next() {
                Some(Arg::Text(u)) => out.push(String::from_utf16_lossy(u)),
                _ => return Err(CryptoError::type_error("Expected string sequence element")),
            }
        }
        Ok(out)
    }

    fn take_string_seq_opt(&mut self) -> Result<Option<Vec<String>>, CryptoError> {
        match self.args.get(self.pos) {
            Some(Arg::Missing | Arg::ExplicitUndefined) => {
                self.pos += 1;
                Ok(None)
            }
            Some(Arg::Group(_)) => self.take_string_seq().map(Some),
            _ => Err(CryptoError::type_error("Expected string sequence")),
        }
    }

    fn take_hash_opt(&mut self) -> Result<Option<HashAlg>, CryptoError> {
        match self.args.get(self.pos) {
            Some(Arg::Missing | Arg::ExplicitUndefined) => {
                self.pos += 1;
                Ok(None)
            }
            Some(Arg::Text(u)) => {
                self.pos += 1;
                HashAlg::parse(&String::from_utf16_lossy(u)).map(Some)
            }
            Some(Arg::Group(_)) => {
                let mut g = self.take_group()?;
                let name = g.take_text_opt()?.ok_or_else(|| {
                    CryptoError::type_error("Algorithm: name: Missing required property")
                })?;
                HashAlg::parse(&name).map(Some)
            }
            _ => Err(CryptoError::type_error("Invalid hash algorithm")),
        }
    }

    fn take_alg_name(&mut self) -> Result<String, CryptoError> {
        self.take_text_opt()?
            .ok_or_else(|| CryptoError::type_error("Algorithm: name: Missing required property"))
    }
}

fn crypto_err(err: CryptoError) -> Return {
    if err.name == "TypeError" {
        Return::OwnedTypeError(err.message)
    } else {
        Return::DomException(DomException::new(err.message, err.name.into()))
    }
}

fn crypto_err_ret(err: CryptoError) -> Return {
    crypto_err(err)
}

fn parse_jwk(group: &mut ArgCursor<'_>) -> Result<JwkInput, CryptoError> {
    let alg = group.take_text_opt()?;
    let crv = group.take_text_opt()?;
    let d = group.take_text_opt()?;
    let dp = group.take_text_opt()?;
    let dq = group.take_text_opt()?;
    let e = group.take_text_opt()?;
    let ext = group.take_bool_opt()?;
    let k = group.take_text_opt()?;
    let key_ops = group.take_string_seq_opt()?;
    let kty = group.take_text_opt()?;
    let n = group.take_text_opt()?;
    let has_oth = match group.args.get(group.pos) {
        Some(Arg::Missing | Arg::ExplicitUndefined) => {
            group.pos += 1;
            false
        }
        Some(Arg::Group(_)) => {
            let oth = group.take_group()?;
            !oth.args.is_empty()
        }
        _ => return Err(CryptoError::data("Invalid JWK 'oth' field")),
    };
    let p = group.take_text_opt()?;
    let q = group.take_text_opt()?;
    let qi = group.take_text_opt()?;
    let use_ = group.take_text_opt()?;
    let x = group.take_text_opt()?;
    let y = group.take_text_opt()?;
    Ok(JwkInput {
        kty,
        alg,
        use_,
        key_ops,
        ext,
        k,
        crv,
        x,
        y,
        d,
        n,
        e,
        p,
        q,
        dp,
        dq,
        qi,
        has_oth,
    })
}

fn to_u16_enforce(value: Option<f64>, label: &str) -> Result<u16, CryptoError> {
    let Some(n) = value else {
        return Err(CryptoError::type_error(format!("{label} is required")));
    };
    if !n.is_finite() || n < 0.0 || n > f64::from(u16::MAX) {
        return Err(CryptoError::type_error(format!("{label} is out of range")));
    }
    Ok(n.trunc() as u16)
}

fn to_u32_enforce(value: Option<f64>, label: &str) -> Result<u32, CryptoError> {
    let Some(n) = value else {
        return Err(CryptoError::type_error(format!("{label} is required")));
    };
    if !n.is_finite() || n < 0.0 || n > f64::from(u32::MAX) {
        return Err(CryptoError::type_error(format!("{label} is out of range")));
    }
    Ok(n.trunc() as u32)
}

fn to_u8_enforce(value: Option<f64>, label: &str) -> Result<u8, CryptoError> {
    let Some(n) = value else {
        return Err(CryptoError::type_error(format!("{label} is required")));
    };
    if !n.is_finite() || n < 0.0 || n > f64::from(u8::MAX) {
        return Err(CryptoError::type_error(format!("{label} is out of range")));
    }
    Ok(n.trunc() as u8)
}

fn parse_gen_params(c: &mut ArgCursor<'_>) -> Result<GenParams, CryptoError> {
    let (name, length, hash, modulus_length, public_exponent, named_curve) = match c.args.get(c.pos)
    {
        Some(Arg::Text(_)) => (c.take_alg_name()?, None, None, None, None, None),
        Some(Arg::Group(_)) => {
            let mut g = c.take_group()?;
            (
                g.take_alg_name()?,
                g.take_num_opt()?,
                g.take_hash_opt()?,
                g.take_num_opt()?,
                g.take_bytes_opt()?,
                g.take_text_opt()?,
            )
        }
        _ => return Err(CryptoError::type_error("Invalid algorithm")),
    };
    match name.to_ascii_uppercase().as_str() {
        "AES-CTR" => Ok(GenParams::AesCtr {
            length: to_u16_enforce(length, "length")?,
        }),
        "AES-CBC" => Ok(GenParams::AesCbc {
            length: to_u16_enforce(length, "length")?,
        }),
        "AES-GCM" => Ok(GenParams::AesGcm {
            length: to_u16_enforce(length, "length")?,
        }),
        "AES-KW" => Ok(GenParams::AesKw {
            length: to_u16_enforce(length, "length")?,
        }),
        "HMAC" => {
            let hash = hash.ok_or_else(|| CryptoError::type_error("HMAC hash is required"))?;
            let length = match length {
                Some(n) => Some(to_u32_enforce(Some(n), "length")?),
                None => None,
            };
            Ok(GenParams::Hmac { hash, length })
        }
        "RSASSA-PKCS1-V1_5" | "RSA-PSS" | "RSA-OAEP" => {
            let modulus_length = to_u32_enforce(modulus_length, "modulusLength")?;
            let public_exponent = public_exponent
                .ok_or_else(|| CryptoError::type_error("publicExponent is required"))?;
            let hash = hash.ok_or_else(|| CryptoError::type_error("RSA hash is required"))?;
            Ok(match name.to_ascii_uppercase().as_str() {
                "RSASSA-PKCS1-V1_5" => GenParams::RsaSsaPkcs1v15 {
                    modulus_length,
                    public_exponent,
                    hash,
                },
                "RSA-PSS" => GenParams::RsaPss {
                    modulus_length,
                    public_exponent,
                    hash,
                },
                _ => GenParams::RsaOaep {
                    modulus_length,
                    public_exponent,
                    hash,
                },
            })
        }
        "ECDSA" => {
            let curve = named_curve
                .ok_or_else(|| CryptoError::type_error("ECDSA namedCurve is required"))?;
            Ok(GenParams::Ecdsa {
                named_curve: NamedCurve::parse(&curve)?,
            })
        }
        "ECDH" => {
            let curve = named_curve
                .ok_or_else(|| CryptoError::type_error("ECDH namedCurve is required"))?;
            Ok(GenParams::Ecdh {
                named_curve: NamedCurve::parse(&curve)?,
            })
        }
        "ED25519" => Ok(GenParams::Ed25519),
        "X25519" => Ok(GenParams::X25519),
        _ => Err(CryptoError::not_supported("Unrecognized algorithm name")),
    }
}

fn parse_import_params(c: &mut ArgCursor<'_>) -> Result<ImportParams, CryptoError> {
    let (name, length, hash, named_curve) = match c.args.get(c.pos) {
        Some(Arg::Text(_)) => (c.take_alg_name()?, None, None, None),
        Some(Arg::Group(_)) => {
            let mut g = c.take_group()?;
            (
                g.take_alg_name()?,
                g.take_num_opt()?,
                g.take_hash_opt()?,
                g.take_text_opt()?,
            )
        }
        _ => return Err(CryptoError::type_error("Invalid algorithm")),
    };
    match name.to_ascii_uppercase().as_str() {
        "AES-CTR" => Ok(ImportParams::AesCtr),
        "AES-CBC" => Ok(ImportParams::AesCbc),
        "AES-GCM" => Ok(ImportParams::AesGcm),
        "AES-KW" => Ok(ImportParams::AesKw),
        "HMAC" => {
            let hash = hash.ok_or_else(|| CryptoError::type_error("HMAC hash is required"))?;
            let length = match length {
                Some(n) => Some(to_u32_enforce(Some(n), "length")?),
                None => None,
            };
            Ok(ImportParams::Hmac { hash, length })
        }
        "RSASSA-PKCS1-V1_5" => Ok(ImportParams::RsaSsaPkcs1v15 {
            hash: hash.ok_or_else(|| CryptoError::type_error("RSA hash is required"))?,
        }),
        "RSA-PSS" => Ok(ImportParams::RsaPss {
            hash: hash.ok_or_else(|| CryptoError::type_error("RSA hash is required"))?,
        }),
        "RSA-OAEP" => Ok(ImportParams::RsaOaep {
            hash: hash.ok_or_else(|| CryptoError::type_error("RSA hash is required"))?,
        }),
        "ECDSA" => {
            let curve = named_curve
                .ok_or_else(|| CryptoError::type_error("ECDSA namedCurve is required"))?;
            Ok(ImportParams::Ecdsa {
                named_curve: NamedCurve::parse(&curve)?,
            })
        }
        "ECDH" => {
            let curve = named_curve
                .ok_or_else(|| CryptoError::type_error("ECDH namedCurve is required"))?;
            Ok(ImportParams::Ecdh {
                named_curve: NamedCurve::parse(&curve)?,
            })
        }
        "ED25519" => Ok(ImportParams::Ed25519),
        "X25519" => Ok(ImportParams::X25519),
        "PBKDF2" => Ok(ImportParams::Pbkdf2),
        "HKDF" => Ok(ImportParams::Hkdf),
        _ => Err(CryptoError::not_supported("Unrecognized algorithm name")),
    }
}

fn parse_derive_target(c: &mut ArgCursor<'_>) -> Result<DeriveKeyTarget, CryptoError> {
    let (name, length, hash, _) = match c.args.get(c.pos) {
        Some(Arg::Text(_)) => (c.take_alg_name()?, None, None, None),
        Some(Arg::Group(_)) => {
            let mut g = c.take_group()?;
            (
                g.take_alg_name()?,
                g.take_num_opt()?,
                g.take_hash_opt()?,
                g.take_text_opt()?,
            )
        }
        _ => return Err(CryptoError::type_error("Invalid derivedKeyType")),
    };
    match name.to_ascii_uppercase().as_str() {
        "AES-CTR" => Ok(DeriveKeyTarget::AesCtr {
            length: to_u16_enforce(length, "length")?,
        }),
        "AES-CBC" => Ok(DeriveKeyTarget::AesCbc {
            length: to_u16_enforce(length, "length")?,
        }),
        "AES-GCM" => Ok(DeriveKeyTarget::AesGcm {
            length: to_u16_enforce(length, "length")?,
        }),
        "AES-KW" => Ok(DeriveKeyTarget::AesKw {
            length: to_u16_enforce(length, "length")?,
        }),
        "HMAC" => {
            let hash = hash.ok_or_else(|| CryptoError::type_error("HMAC hash is required"))?;
            let length = match length {
                Some(n) => Some(to_u32_enforce(Some(n), "length")?),
                None => None,
            };
            Ok(DeriveKeyTarget::Hmac { hash, length })
        }
        _ => Err(CryptoError::not_supported(
            "Unsupported derivedKeyType algorithm",
        )),
    }
}

fn parse_crypt_params(c: &mut ArgCursor<'_>) -> Result<CryptParams, CryptoError> {
    let (name, counter, length, iv, additional_data, tag_length, label) = match c.args.get(c.pos) {
        Some(Arg::Text(_)) => (c.take_alg_name()?, None, None, None, None, None, None),
        Some(Arg::Group(_)) => {
            let mut g = c.take_group()?;
            (
                g.take_alg_name()?,
                g.take_bytes_opt()?,
                g.take_num_opt()?,
                g.take_bytes_opt()?,
                g.take_bytes_opt()?,
                g.take_num_opt()?,
                g.take_bytes_opt()?,
            )
        }
        _ => return Err(CryptoError::type_error("Invalid algorithm")),
    };
    match name.to_ascii_uppercase().as_str() {
        "AES-CTR" => Ok(CryptParams::AesCtr {
            counter: counter
                .ok_or_else(|| CryptoError::type_error("AES-CTR counter is required"))?,
            length: to_u8_enforce(length, "length")?,
        }),
        "AES-CBC" => Ok(CryptParams::AesCbc {
            iv: iv.ok_or_else(|| CryptoError::type_error("AES-CBC iv is required"))?,
        }),
        "AES-GCM" => Ok(CryptParams::AesGcm {
            iv: iv.ok_or_else(|| CryptoError::type_error("AES-GCM iv is required"))?,
            additional_data: additional_data.unwrap_or_default(),
            tag_length: match tag_length {
                Some(n) => to_u8_enforce(Some(n), "tagLength")?,
                None => 128,
            },
        }),
        "AES-KW" => Ok(CryptParams::AesKw),
        "RSA-OAEP" => Ok(CryptParams::RsaOaep {
            label: label.unwrap_or_default(),
        }),
        _ => Err(CryptoError::not_supported("Unrecognized algorithm name")),
    }
}

fn parse_sign_params(c: &mut ArgCursor<'_>) -> Result<SignParams, CryptoError> {
    let (name, hash, salt_length) = match c.args.get(c.pos) {
        Some(Arg::Text(_)) => (c.take_alg_name()?, None, None),
        Some(Arg::Group(_)) => {
            let mut g = c.take_group()?;
            (g.take_alg_name()?, g.take_hash_opt()?, g.take_num_opt()?)
        }
        _ => return Err(CryptoError::type_error("Invalid algorithm")),
    };
    match name.to_ascii_uppercase().as_str() {
        "HMAC" => Ok(SignParams::Hmac),
        "RSASSA-PKCS1-V1_5" => Ok(SignParams::RsaSsaPkcs1v15),
        "RSA-PSS" => Ok(SignParams::RsaPss {
            salt_length: to_u32_enforce(salt_length, "saltLength")?,
        }),
        "ECDSA" => Ok(SignParams::Ecdsa {
            hash: hash.ok_or_else(|| CryptoError::type_error("ECDSA hash is required"))?,
        }),
        "ED25519" => Ok(SignParams::Ed25519),
        _ => Err(CryptoError::not_supported("Unrecognized algorithm name")),
    }
}

fn parse_derive_params(
    session: &Session,
    c: &mut ArgCursor<'_>,
) -> Result<DeriveParams, CryptoError> {
    let (name, salt, iterations, hash, info, public_handle) = match c.args.get(c.pos) {
        Some(Arg::Text(_)) => (c.take_alg_name()?, None, None, None, None, None),
        Some(Arg::Group(_)) => {
            let mut g = c.take_group()?;
            (
                g.take_alg_name()?,
                g.take_bytes_opt()?,
                g.take_num_opt()?,
                g.take_hash_opt()?,
                g.take_bytes_opt()?,
                g.take_handle_opt()?,
            )
        }
        _ => return Err(CryptoError::type_error("Invalid algorithm")),
    };
    match name.to_ascii_uppercase().as_str() {
        "PBKDF2" => Ok(DeriveParams::Pbkdf2 {
            salt: salt.ok_or_else(|| CryptoError::type_error("PBKDF2 salt is required"))?,
            iterations: to_u32_enforce(iterations, "iterations")?,
            hash: hash.ok_or_else(|| CryptoError::type_error("PBKDF2 hash is required"))?,
        }),
        "HKDF" => Ok(DeriveParams::Hkdf {
            hash: hash.ok_or_else(|| CryptoError::type_error("HKDF hash is required"))?,
            salt: salt.ok_or_else(|| CryptoError::type_error("HKDF salt is required"))?,
            info: info.ok_or_else(|| CryptoError::type_error("HKDF info is required"))?,
        }),
        "ECDH" | "X25519" => {
            let handle = public_handle
                .ok_or_else(|| CryptoError::type_error("public CryptoKey is required"))?;
            let public = get_crypto_key(session, handle)?.clone();
            if name.eq_ignore_ascii_case("ECDH") {
                Ok(DeriveParams::Ecdh { public })
            } else {
                Ok(DeriveParams::X25519 { public })
            }
        }
        _ => Err(CryptoError::not_supported("Unrecognized algorithm name")),
    }
}

fn get_crypto_key(session: &Session, handle: u64) -> Result<&CryptoKey, CryptoError> {
    session
        .objects
        .get(&handle)
        .and_then(CryptoKey::get)
        .ok_or_else(|| CryptoError::type_error("Expected a CryptoKey"))
}

fn take_bool_req(c: &mut ArgCursor<'_>) -> Result<bool, CryptoError> {
    match c.next() {
        Some(Arg::Boolean(b)) => Ok(*b),
        _ => Err(CryptoError::type_error("Expected boolean")),
    }
}

fn take_bytes_req(c: &mut ArgCursor<'_>) -> Result<Vec<u8>, CryptoError> {
    match c.next() {
        Some(Arg::Bytes(b)) => Ok(b.to_vec()),
        _ => Err(CryptoError::type_error("Expected BufferSource")),
    }
}

fn take_handle_req(c: &mut ArgCursor<'_>) -> Result<u64, CryptoError> {
    match c.next() {
        Some(Arg::Handle(h)) => Ok(*h),
        _ => Err(CryptoError::type_error("Expected CryptoKey")),
    }
}

fn take_text_req(c: &mut ArgCursor<'_>) -> Result<String, CryptoError> {
    match c.next() {
        Some(Arg::Text(u)) => Ok(String::from_utf16_lossy(u)),
        _ => Err(CryptoError::type_error("Expected string")),
    }
}

fn buf_return(bytes: Vec<u8>) -> Return {
    Return::Payload(Read::Buffer(Blob::from_bytes(bytes, "")), 0)
}

pub(crate) fn execute(
    session: &mut Session,
    owner: &str,
    key: &str,
    _action: Action,
    receiver: u64,
    realm: u32,
    args: &[Arg<'_>],
) -> Option<Return> {
    match (owner, key) {
        ("Window" | "WorkerGlobalScope", "crypto") => {
            if let Some(&(id, _)) = session.crypto.by_realm.get(&realm)
                && id != 0
                && session.objects.contains_key(&id)
            {
                return Some(Return::SameObject(id));
            }
            let id = session.insert_owned(Cleanup::Crypto, Object::host_object("Crypto"));
            session.crypto.by_realm.entry(realm).or_insert((0, None)).0 = id;
            session.crypto.owners.insert(id, realm);
            Some(Return::SameObject(id))
        }
        ("Crypto", "subtle") => {
            let crypto_realm = *session.crypto.owners.get(&receiver)?;
            if let Some(&(_, Some(id))) = session.crypto.by_realm.get(&crypto_realm)
                && session.objects.contains_key(&id)
            {
                return Some(Return::SameObject(id));
            }
            let id = session.insert_owned(Cleanup::Crypto, Object::host_object("SubtleCrypto"));
            session
                .crypto
                .by_realm
                .entry(crypto_realm)
                .or_insert((receiver, None))
                .1 = Some(id);
            session.crypto.owners.insert(id, crypto_realm);
            Some(Return::SameObject(id))
        }
        ("Crypto", "randomUUID") => {
            Some(Return::Text(crypto::random_uuid().encode_utf16().collect()))
        }
        ("Crypto", "getRandomValues") => {
            let [Arg::Boolean(is_int), Arg::Number(byte_len)] = args else {
                return None;
            };
            if !*is_int {
                return Some(Return::Exception(
                    "TypeMismatchError",
                    "Failed to execute 'getRandomValues' on 'Crypto': The provided ArrayBufferView value must be an integer type.",
                ));
            }
            let len = byte_len.trunc().max(0.0) as usize;
            if len > MAX_RANDOM_BYTES {
                return Some(Return::DomException(DomException::quota_exceeded(
                    "Failed to execute 'getRandomValues' on 'Crypto': The ArrayBufferView's byte length exceeds 65536.".into(),
                )));
            }
            Some(Return::WriteView(crypto::fill_random(len)))
        }
        ("CryptoKey", "type") => {
            let ck = session.objects.get(&receiver).and_then(CryptoKey::get)?;
            Some(Return::Text(ck.key_type.as_str().encode_utf16().collect()))
        }
        ("CryptoKey", "extractable") => {
            let ck = session.objects.get(&receiver).and_then(CryptoKey::get)?;
            Some(Return::Boolean(ck.extractable))
        }
        ("CryptoKey", "usages") => {
            let ck = session.objects.get(&receiver).and_then(CryptoKey::get)?;
            Some(Return::Strings(usage::to_strings(ck.usages)))
        }
        ("CryptoKey", "algorithm") => {
            let ck = session.objects.get(&receiver).and_then(CryptoKey::get)?;
            if let Some((name, mod_len, exp, hash_name)) = ck.algorithm.rsa_parts() {
                Some(Return::Record(vec![
                    RecordField::Text("name", name.to_owned()),
                    RecordField::Number("modulusLength", f64::from(mod_len)),
                    RecordField::Uint8Array("publicExponent", exp),
                    RecordField::Json("hash", format!(r#"{{"name":"{hash_name}"}}"#)),
                ]))
            } else {
                Some(Return::Json(
                    ck.algorithm.to_json().encode_utf16().collect(),
                ))
            }
        }
        ("SubtleCrypto", "digest") => {
            let mut c = ArgCursor::new(args);
            let alg = match c.take_hash_opt() {
                Ok(Some(a)) => a,
                Ok(None) => {
                    return Some(Return::TypeError(
                        "Algorithm: name: Missing required property",
                    ));
                }
                Err(e) => return Some(crypto_err_ret(e)),
            };
            let bytes = match take_bytes_req(&mut c) {
                Ok(b) => b,
                Err(e) => return Some(crypto_err_ret(e)),
            };
            Some(buf_return(crypto::digest(alg, &bytes)))
        }
        ("SubtleCrypto", "generateKey") => {
            let result = (|| {
                let mut c = ArgCursor::new(args);
                let params = parse_gen_params(&mut c)?;
                let extractable = take_bool_req(&mut c)?;
                let usages_list = c.take_string_seq()?;
                let usages = usage::parse_list(&usages_list)?;
                crypto::generate_key(params, extractable, usages)
            })();
            match result {
                Ok(GeneratedKey::Single(key)) => {
                    Some(Return::Object(session.insert(key.into_object())))
                }
                Ok(GeneratedKey::Pair { public, private }) => {
                    let pub_id = session.insert(public.into_object());
                    let priv_id = session.insert(private.into_object());
                    Some(Return::Record(vec![
                        RecordField::Object("publicKey", pub_id),
                        RecordField::Object("privateKey", priv_id),
                    ]))
                }
                Err(e) => Some(crypto_err_ret(e)),
            }
        }
        ("SubtleCrypto", "importKey") => {
            let result = (|| {
                let mut c = ArgCursor::new(args);
                let format = KeyFormat::parse(&take_text_req(&mut c)?)?;
                let key_data = match c.args.get(c.pos) {
                    Some(Arg::Bytes(_)) => ImportKeyData::Bytes(take_bytes_req(&mut c)?),
                    Some(Arg::Group(_)) => {
                        let mut g = c.take_group()?;
                        ImportKeyData::Jwk(Box::new(parse_jwk(&mut g)?))
                    }
                    _ => return Err(CryptoError::type_error("Invalid keyData")),
                };
                let params = parse_import_params(&mut c)?;
                let extractable = take_bool_req(&mut c)?;
                let usages_list = c.take_string_seq()?;
                let usages = usage::parse_list(&usages_list)?;
                crypto::import_key(format, key_data, params, extractable, usages)
            })();
            match result {
                Ok(ck) => Some(Return::Object(session.insert(ck.into_object()))),
                Err(e) => Some(crypto_err_ret(e)),
            }
        }
        ("SubtleCrypto", "exportKey") => {
            let result = (|| {
                let mut c = ArgCursor::new(args);
                let format = KeyFormat::parse(&take_text_req(&mut c)?)?;
                let ck = get_crypto_key(session, take_handle_req(&mut c)?)?;
                crypto::export_key(format, ck)
            })();
            match result {
                Ok(ExportResult::Bytes(bytes)) => Some(buf_return(bytes)),
                Ok(ExportResult::Jwk(json)) => Some(Return::Json(json.encode_utf16().collect())),
                Err(e) => Some(crypto_err_ret(e)),
            }
        }
        ("SubtleCrypto", "encrypt" | "decrypt") => {
            let is_encrypt = key == "encrypt";
            let result = (|| {
                let mut c = ArgCursor::new(args);
                let params = parse_crypt_params(&mut c)?;
                let ck = get_crypto_key(session, take_handle_req(&mut c)?)?;
                let data = take_bytes_req(&mut c)?;
                if is_encrypt {
                    crypto::encrypt(&params, ck, &data)
                } else {
                    crypto::decrypt(&params, ck, &data)
                }
            })();
            match result {
                Ok(bytes) => Some(buf_return(bytes)),
                Err(e) => Some(crypto_err_ret(e)),
            }
        }
        ("SubtleCrypto", "sign") => {
            let result = (|| {
                let mut c = ArgCursor::new(args);
                let params = parse_sign_params(&mut c)?;
                let ck = get_crypto_key(session, take_handle_req(&mut c)?)?;
                let data = take_bytes_req(&mut c)?;
                crypto::sign(&params, ck, &data)
            })();
            match result {
                Ok(bytes) => Some(buf_return(bytes)),
                Err(e) => Some(crypto_err_ret(e)),
            }
        }
        ("SubtleCrypto", "verify") => {
            let result = (|| {
                let mut c = ArgCursor::new(args);
                let params = parse_sign_params(&mut c)?;
                let ck = get_crypto_key(session, take_handle_req(&mut c)?)?;
                let sig = take_bytes_req(&mut c)?;
                let data = take_bytes_req(&mut c)?;
                crypto::verify(&params, ck, &sig, &data)
            })();
            match result {
                Ok(valid) => Some(Return::Boolean(valid)),
                Err(e) => Some(crypto_err_ret(e)),
            }
        }
        ("SubtleCrypto", "deriveBits") => {
            let result = (|| {
                let mut c = ArgCursor::new(args);
                let params = parse_derive_params(session, &mut c)?;
                let base_key = get_crypto_key(session, take_handle_req(&mut c)?)?;
                let length = match c.take_num_opt()? {
                    Some(n) => Some(to_u32_enforce(Some(n), "length")?),
                    None => None,
                };
                crypto::derive_bits(&params, base_key, length)
            })();
            match result {
                Ok(bytes) => Some(buf_return(bytes)),
                Err(e) => Some(crypto_err_ret(e)),
            }
        }
        ("SubtleCrypto", "deriveKey") => {
            let result = (|| {
                let mut c = ArgCursor::new(args);
                let params = parse_derive_params(session, &mut c)?;
                let base_key = get_crypto_key(session, take_handle_req(&mut c)?)?;
                let target = parse_derive_target(&mut c)?;
                let extractable = take_bool_req(&mut c)?;
                let usages_list = c.take_string_seq()?;
                let usages = usage::parse_list(&usages_list)?;
                crypto::derive_key(&params, base_key, target, extractable, usages)
            })();
            match result {
                Ok(ck) => Some(Return::Object(session.insert(ck.into_object()))),
                Err(e) => Some(crypto_err_ret(e)),
            }
        }
        ("SubtleCrypto", "wrapKey") => {
            let result = (|| {
                let mut c = ArgCursor::new(args);
                let format = KeyFormat::parse(&take_text_req(&mut c)?)?;
                let target_key = get_crypto_key(session, take_handle_req(&mut c)?)?;
                let wrap_key = get_crypto_key(session, take_handle_req(&mut c)?)?;
                let params = parse_crypt_params(&mut c)?;
                crypto::wrap_key(format, target_key, wrap_key, &params)
            })();
            match result {
                Ok(bytes) => Some(buf_return(bytes)),
                Err(e) => Some(crypto_err_ret(e)),
            }
        }
        ("SubtleCrypto", "unwrapKey") => {
            let result = (|| {
                let mut c = ArgCursor::new(args);
                let format = KeyFormat::parse(&take_text_req(&mut c)?)?;
                let wrapped = take_bytes_req(&mut c)?;
                let unwrap_key = get_crypto_key(session, take_handle_req(&mut c)?)?;
                let unwrap_params = parse_crypt_params(&mut c)?;
                let unwrapped_params = parse_import_params(&mut c)?;
                let extractable = take_bool_req(&mut c)?;
                let usages_list = c.take_string_seq()?;
                let usages = usage::parse_list(&usages_list)?;
                crypto::unwrap_key(
                    format,
                    &wrapped,
                    unwrap_key,
                    &unwrap_params,
                    unwrapped_params,
                    extractable,
                    usages,
                )
            })();
            match result {
                Ok(ck) => Some(Return::Object(session.insert(ck.into_object()))),
                Err(e) => Some(crypto_err_ret(e)),
            }
        }
        _ => None,
    }
}
