//! Base64url and JWK parsing/validation helpers shared by all WebCrypto algorithms.
use super::{CryptoError, CryptoKey, HashAlg, KeyAlgorithm, Result, usage};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;

#[derive(Debug, Default, Clone)]
pub struct JwkInput {
    pub kty: Option<String>,
    pub alg: Option<String>,
    pub use_: Option<String>,
    pub key_ops: Option<Vec<String>>,
    pub ext: Option<bool>,
    pub k: Option<String>,
    pub crv: Option<String>,
    pub x: Option<String>,
    pub y: Option<String>,
    pub d: Option<String>,
    pub n: Option<String>,
    pub e: Option<String>,
    pub p: Option<String>,
    pub q: Option<String>,
    pub dp: Option<String>,
    pub dq: Option<String>,
    pub qi: Option<String>,
    pub has_oth: bool,
}

impl JwkInput {
    pub fn validate_common(&self, extractable: bool, usages: u8) -> Result<()> {
        if self.ext == Some(false) && extractable {
            return Err(CryptoError::data(
                "JWK 'ext' property is false while extractable is true",
            ));
        }
        if let Some(ops) = &self.key_ops {
            let jwk_mask = usage::parse_list(ops)
                .map_err(|_| CryptoError::data("Unrecognized key_ops value in JWK"))?;
            if usages & !jwk_mask != 0 {
                return Err(CryptoError::data(
                    "The JWK 'key_ops' member was inconsistent with that of the specified usages",
                ));
            }
        }
        if let Some(u) = &self.use_ {
            let allowed = match u.as_str() {
                "enc" => {
                    usage::ENCRYPT
                        | usage::DECRYPT
                        | usage::WRAP_KEY
                        | usage::UNWRAP_KEY
                        | usage::DERIVE_KEY
                        | usage::DERIVE_BITS
                }
                "sig" => usage::SIGN | usage::VERIFY,
                _ => {
                    return Err(CryptoError::data(
                        "The JWK 'use' member could not be parsed",
                    ));
                }
            };
            if usages & !allowed != 0 {
                return Err(CryptoError::data(
                    "The JWK 'use' member was inconsistent with that of the specified usages",
                ));
            }
        }
        Ok(())
    }
}

pub fn b64u_encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn b64u_decode(input: &str) -> Result<Vec<u8>> {
    if input.contains('=') || input.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(CryptoError::data("Invalid base64url encoding in JWK"));
    }
    URL_SAFE_NO_PAD
        .decode(input.as_bytes())
        .map_err(|_| CryptoError::data("Invalid base64url encoding in JWK"))
}

pub fn parse_jwk_json(text: &str) -> Result<JwkInput> {
    let val: Value =
        serde_json::from_str(text).map_err(|_| CryptoError::data("Invalid JWK JSON"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| CryptoError::data("JWK must be a JSON object"))?;
    let str_field = |k: &str| -> Result<Option<String>> {
        match obj.get(k) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            _ => Err(CryptoError::data(format!("JWK '{k}' must be a string"))),
        }
    };
    let ext = match obj.get("ext") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        _ => return Err(CryptoError::data("JWK 'ext' must be a boolean")),
    };
    let key_ops = match obj.get("key_ops") {
        None => None,
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item
                    .as_str()
                    .ok_or_else(|| CryptoError::data("JWK 'key_ops' entries must be strings"))?;
                out.push(s.to_owned());
            }
            Some(out)
        }
        _ => return Err(CryptoError::data("JWK 'key_ops' must be an array")),
    };
    let has_oth = match obj.get("oth") {
        None => false,
        Some(Value::Array(arr)) => !arr.is_empty(),
        _ => return Err(CryptoError::data("JWK 'oth' must be an array")),
    };
    Ok(JwkInput {
        kty: str_field("kty")?,
        alg: str_field("alg")?,
        use_: str_field("use")?,
        key_ops,
        ext,
        k: str_field("k")?,
        crv: str_field("crv")?,
        x: str_field("x")?,
        y: str_field("y")?,
        d: str_field("d")?,
        n: str_field("n")?,
        e: str_field("e")?,
        p: str_field("p")?,
        q: str_field("q")?,
        dp: str_field("dp")?,
        dq: str_field("dq")?,
        qi: str_field("qi")?,
        has_oth,
    })
}

pub fn aes_jwk_alg(name: &str, bits: u16) -> Option<&'static str> {
    match (name, bits) {
        ("AES-CTR", 128) => Some("A128CTR"),
        ("AES-CTR", 256) => Some("A256CTR"),
        ("AES-CBC", 128) => Some("A128CBC"),
        ("AES-CBC", 256) => Some("A256CBC"),
        ("AES-GCM", 128) => Some("A128GCM"),
        ("AES-GCM", 256) => Some("A256GCM"),
        ("AES-KW", 128) => Some("A128KW"),
        ("AES-KW", 256) => Some("A256KW"),
        _ => None,
    }
}

pub fn hmac_jwk_alg(hash: HashAlg) -> &'static str {
    match hash {
        HashAlg::Sha1 => "HS1",
        HashAlg::Sha256 => "HS256",
        HashAlg::Sha384 => "HS384",
        HashAlg::Sha512 => "HS512",
    }
}

pub fn import_oct_jwk(jwk: &JwkInput, aes_name: Option<&str>) -> Result<Vec<u8>> {
    if jwk.kty.as_deref() != Some("oct") {
        return Err(CryptoError::data("The JWK 'kty' member must be 'oct'"));
    }
    let k = jwk
        .k
        .as_deref()
        .ok_or_else(|| CryptoError::data("The JWK 'k' member is required"))?;
    let bytes = b64u_decode(k)?;
    if let (Some(name), Some(alg)) = (aes_name, jwk.alg.as_deref()) {
        let bits = (bytes.len() * 8) as u16;
        if aes_jwk_alg(name, bits) != Some(alg) {
            return Err(CryptoError::data(
                "The JWK 'alg' member does not match the specified algorithm",
            ));
        }
    }
    Ok(bytes)
}

pub fn import_hmac_jwk(jwk: &JwkInput, hash: HashAlg) -> Result<Vec<u8>> {
    if jwk.kty.as_deref() != Some("oct") {
        return Err(CryptoError::data("The JWK 'kty' member must be 'oct'"));
    }
    if let Some(alg) = jwk.alg.as_deref()
        && alg != hmac_jwk_alg(hash)
    {
        return Err(CryptoError::data(
            "The JWK 'alg' member does not match the specified HMAC hash",
        ));
    }
    let k = jwk
        .k
        .as_deref()
        .ok_or_else(|| CryptoError::data("The JWK 'k' member is required"))?;
    b64u_decode(k)
}

pub fn export_symmetric_jwk(key: &CryptoKey, raw: &[u8]) -> Result<String> {
    let alg = match key.algorithm {
        KeyAlgorithm::AesCtr { length } => aes_jwk_alg("AES-CTR", length),
        KeyAlgorithm::AesCbc { length } => aes_jwk_alg("AES-CBC", length),
        KeyAlgorithm::AesGcm { length } => aes_jwk_alg("AES-GCM", length),
        KeyAlgorithm::AesKw { length } => aes_jwk_alg("AES-KW", length),
        KeyAlgorithm::Hmac { hash, .. } => Some(hmac_jwk_alg(hash)),
        _ => return Err(CryptoError::not_supported("Key cannot be exported as JWK")),
    };
    let mut obj = serde_json::Map::new();
    obj.insert("kty".into(), "oct".into());
    if let Some(a) = alg {
        obj.insert("alg".into(), a.into());
    }
    obj.insert("k".into(), b64u_encode(raw).into());
    obj.insert("ext".into(), key.extractable.into());
    obj.insert("key_ops".into(), usage::to_strings(key.usages).into());
    Ok(serde_json::Value::Object(obj).to_string())
}
