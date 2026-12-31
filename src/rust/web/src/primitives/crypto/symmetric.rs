//! Symmetric WebCrypto algorithms: AES-CTR/CBC/GCM/KW, HMAC, PBKDF2, HKDF.
use super::{CryptoError, CryptoKey, HashAlg, KeyAlgorithm, KeyMaterial, KeyType, Result};
use aes::{
    Aes128, Aes256,
    cipher::{BlockDecrypt, BlockEncrypt, KeyInit, generic_array::GenericArray},
};
use ghash::{GHash, universal_hash::UniversalHash};
use hmac::{Hmac, Mac};
use rand_core::{OsRng, RngCore};
use sha1::Sha1;
use sha2::{Sha256, Sha384, Sha512};
use subtle::ConstantTimeEq;

enum AesCipher {
    A128(Box<Aes128>),
    A256(Box<Aes256>),
}

impl AesCipher {
    fn new(key: &[u8]) -> Result<Self> {
        match key.len() {
            16 => Ok(Self::A128(Box::new(Aes128::new(GenericArray::from_slice(
                key,
            ))))),
            32 => Ok(Self::A256(Box::new(Aes256::new(GenericArray::from_slice(
                key,
            ))))),
            _ => Err(CryptoError::operation("Unsupported AES key length")),
        }
    }

    fn encrypt_block(&self, block: &mut [u8; 16]) {
        let ga = GenericArray::from_mut_slice(block);
        match self {
            Self::A128(c) => c.encrypt_block(ga),
            Self::A256(c) => c.encrypt_block(ga),
        }
    }

    fn decrypt_block(&self, block: &mut [u8; 16]) {
        let ga = GenericArray::from_mut_slice(block);
        match self {
            Self::A128(c) => c.decrypt_block(ga),
            Self::A256(c) => c.decrypt_block(ga),
        }
    }
}

pub fn validate_aes_bit_len(length: u16) -> Result<u16> {
    if matches!(length, 128 | 256) {
        Ok(length)
    } else {
        Err(CryptoError::operation(
            "AES key length must be 128 or 256 bits",
        ))
    }
}

pub fn validate_aes_raw_len(byte_len: usize) -> Result<u16> {
    match byte_len {
        16 => Ok(128),
        32 => Ok(256),
        _ => Err(CryptoError::data("AES key data must be 128 or 256 bits")),
    }
}

pub fn generate_aes(
    algorithm: KeyAlgorithm,
    length: u16,
    extractable: bool,
    usages: u8,
) -> Result<CryptoKey> {
    validate_aes_bit_len(length)?;
    let mut bytes = vec![0u8; usize::from(length / 8)];
    OsRng.fill_bytes(&mut bytes);
    Ok(CryptoKey {
        key_type: KeyType::Secret,
        extractable,
        algorithm,
        usages,
        material: KeyMaterial::Symmetric(bytes),
    })
}

pub fn validate_hmac_raw_len(byte_len: usize, explicit_bits: Option<u32>) -> Result<u32> {
    if byte_len == 0 {
        return Err(CryptoError::data("HMAC key data cannot be empty"));
    }
    let natural = u32::try_from(byte_len.saturating_mul(8))
        .map_err(|_| CryptoError::data("HMAC key is too long"))?;
    match explicit_bits {
        None => Ok(natural),
        Some(0) => Err(CryptoError::data("HMAC key length cannot be 0")),
        Some(req) if req <= natural && natural - req < 8 => Ok(req),
        Some(_) => Err(CryptoError::data(
            "The length attribute must match the supplied HMAC key data",
        )),
    }
}

pub fn generate_hmac(
    hash: HashAlg,
    length: Option<u32>,
    extractable: bool,
    usages: u8,
) -> Result<CryptoKey> {
    let bit_len = length.unwrap_or_else(|| hash.block_size_bits());
    if bit_len == 0 {
        return Err(CryptoError::operation("HMAC key length cannot be 0"));
    }
    let byte_len = bit_len.div_ceil(8) as usize;
    let mut bytes = vec![0u8; byte_len];
    OsRng.fill_bytes(&mut bytes);
    Ok(CryptoKey {
        key_type: KeyType::Secret,
        extractable,
        algorithm: KeyAlgorithm::Hmac {
            hash,
            length: bit_len,
        },
        usages,
        material: KeyMaterial::Symmetric(bytes),
    })
}

pub fn hmac_sign(hash: HashAlg, key: &[u8], data: &[u8]) -> Vec<u8> {
    match hash {
        HashAlg::Sha1 => {
            let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(key).expect("HMAC key");
            mac.update(data);
            mac.finalize().into_bytes().to_vec()
        }
        HashAlg::Sha256 => {
            let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC key");
            mac.update(data);
            mac.finalize().into_bytes().to_vec()
        }
        HashAlg::Sha384 => {
            let mut mac = <Hmac<Sha384> as Mac>::new_from_slice(key).expect("HMAC key");
            mac.update(data);
            mac.finalize().into_bytes().to_vec()
        }
        HashAlg::Sha512 => {
            let mut mac = <Hmac<Sha512> as Mac>::new_from_slice(key).expect("HMAC key");
            mac.update(data);
            mac.finalize().into_bytes().to_vec()
        }
    }
}

pub fn hmac_verify(hash: HashAlg, key: &[u8], signature: &[u8], data: &[u8]) -> bool {
    let expected = hmac_sign(hash, key, data);
    expected.len() == signature.len() && bool::from(expected.ct_eq(signature))
}

fn inc_ctr(block: &mut [u8; 16], counter_bits: u8) {
    let full_bytes = usize::from(counter_bits / 8);
    let rem_bits = counter_bits % 8;
    for i in 0..full_bytes {
        let idx = 15 - i;
        let (next, carry) = block[idx].overflowing_add(1);
        block[idx] = next;
        if !carry {
            return;
        }
    }
    if rem_bits > 0 && full_bytes < 16 {
        let idx = 15 - full_bytes;
        let mask = (1u8 << rem_bits) - 1;
        let low = (block[idx] & mask).wrapping_add(1) & mask;
        block[idx] = (block[idx] & !mask) | low;
    }
}

pub fn aes_ctr(key: &[u8], counter: &[u8], length: u8, data: &[u8]) -> Result<Vec<u8>> {
    if counter.len() != 16 {
        return Err(CryptoError::operation(
            "AES-CTR counter must be 16 bytes long",
        ));
    }
    if !(1..=128).contains(&length) {
        return Err(CryptoError::operation(
            "AES-CTR counter length must be between 1 and 128",
        ));
    }
    let blocks = data.len().div_ceil(16) as u128;
    if length < 128 {
        let max_blocks = 1u128 << length;
        if blocks > max_blocks {
            return Err(CryptoError::data("AES-CTR plaintext exceeds counter space"));
        }
    }
    let cipher = AesCipher::new(key)?;
    let mut ctr = [0u8; 16];
    ctr.copy_from_slice(counter);
    let mut out = data.to_vec();
    for chunk in out.chunks_mut(16) {
        let mut ks = ctr;
        cipher.encrypt_block(&mut ks);
        for (dst, k) in chunk.iter_mut().zip(ks.iter()) {
            *dst ^= k;
        }
        inc_ctr(&mut ctr, length);
    }
    Ok(out)
}

pub fn aes_cbc_encrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    if iv.len() != 16 {
        return Err(CryptoError::operation("AES-CBC iv must be 16 bytes long"));
    }
    let cipher = AesCipher::new(key)?;
    let pad_len = 16 - (data.len() % 16);
    let mut out = Vec::with_capacity(data.len() + pad_len);
    out.extend_from_slice(data);
    out.resize(data.len() + pad_len, pad_len as u8);

    let mut prev = [0u8; 16];
    prev.copy_from_slice(iv);
    for block in out.as_chunks_mut::<16>().0 {
        for (b, p) in block.iter_mut().zip(prev.iter()) {
            *b ^= p;
        }
        cipher.encrypt_block(block);
        prev.copy_from_slice(block);
    }
    Ok(out)
}

pub fn aes_cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    if iv.len() != 16 {
        return Err(CryptoError::operation("AES-CBC iv must be 16 bytes long"));
    }
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err(CryptoError::operation(
            "AES-CBC ciphertext must be a non-empty multiple of 16 bytes",
        ));
    }
    let cipher = AesCipher::new(key)?;
    let mut out = data.to_vec();
    let mut prev = [0u8; 16];
    prev.copy_from_slice(iv);
    for block in out.as_chunks_mut::<16>().0 {
        let ct = *block;
        cipher.decrypt_block(block);
        for (b, p) in block.iter_mut().zip(prev.iter()) {
            *b ^= p;
        }
        prev = ct;
    }
    let last_block = &out[out.len() - 16..];
    let pad = last_block[15] as usize;
    let valid_range = (1..=16).contains(&pad);
    let mut diff = u8::from(!valid_range);
    let expected = last_block[15];
    for (i, &b) in last_block.iter().enumerate() {
        let is_pad = (16 - i) <= pad;
        diff |= (b ^ expected) & (u8::from(is_pad).wrapping_neg());
    }
    if diff != 0 {
        return Err(CryptoError::operation("AES-CBC decryption failed"));
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

fn validate_gcm_params(iv: &[u8], tag_length: u8) -> Result<usize> {
    if iv.is_empty() {
        return Err(CryptoError::operation("AES-GCM iv cannot be empty"));
    }
    if !matches!(tag_length, 32 | 64 | 96 | 104 | 112 | 120 | 128) {
        return Err(CryptoError::operation("Unsupported AES-GCM tagLength"));
    }
    Ok(usize::from(tag_length / 8))
}

fn ghash_update_padded(ghash: &mut GHash, data: &[u8]) {
    ghash.update_padded(data);
}

fn gcm_j0(h: &[u8; 16], iv: &[u8]) -> [u8; 16] {
    if iv.len() == 12 {
        let mut j0 = [0u8; 16];
        j0[..12].copy_from_slice(iv);
        j0[15] = 1;
        j0
    } else {
        let mut ghash = GHash::new(GenericArray::from_slice(h));
        ghash_update_padded(&mut ghash, iv);
        let mut lens = [0u8; 16];
        lens[8..16].copy_from_slice(&((iv.len() as u64) * 8).to_be_bytes());
        ghash_update_padded(&mut ghash, &lens);
        ghash.finalize().into()
    }
}

fn gcm_compute_tag(
    cipher: &AesCipher,
    h: &[u8; 16],
    j0: &[u8; 16],
    aad: &[u8],
    ct: &[u8],
) -> [u8; 16] {
    let mut ghash = GHash::new(GenericArray::from_slice(h));
    ghash_update_padded(&mut ghash, aad);
    ghash_update_padded(&mut ghash, ct);
    let mut lens = [0u8; 16];
    lens[0..8].copy_from_slice(&((aad.len() as u64) * 8).to_be_bytes());
    lens[8..16].copy_from_slice(&((ct.len() as u64) * 8).to_be_bytes());
    ghash_update_padded(&mut ghash, &lens);
    let mut s: [u8; 16] = ghash.finalize().into();
    let mut enc_j0 = *j0;
    cipher.encrypt_block(&mut enc_j0);
    for (dst, m) in s.iter_mut().zip(enc_j0.iter()) {
        *dst ^= m;
    }
    s
}

fn gcm_xor_stream(cipher: &AesCipher, j0: &[u8; 16], buf: &mut [u8]) {
    let mut ctr = *j0;
    inc_ctr(&mut ctr, 32);
    for chunk in buf.chunks_mut(16) {
        let mut ks = ctr;
        cipher.encrypt_block(&mut ks);
        for (dst, k) in chunk.iter_mut().zip(ks.iter()) {
            *dst ^= k;
        }
        inc_ctr(&mut ctr, 32);
    }
}

pub fn aes_gcm_encrypt(
    key: &[u8],
    iv: &[u8],
    aad: &[u8],
    tag_length: u8,
    data: &[u8],
) -> Result<Vec<u8>> {
    let tag_bytes = validate_gcm_params(iv, tag_length)?;
    let cipher = AesCipher::new(key)?;
    let mut h = [0u8; 16];
    cipher.encrypt_block(&mut h);
    let j0 = gcm_j0(&h, iv);
    let mut out = Vec::with_capacity(data.len() + tag_bytes);
    out.extend_from_slice(data);
    gcm_xor_stream(&cipher, &j0, &mut out);
    let tag = gcm_compute_tag(&cipher, &h, &j0, aad, &out);
    out.extend_from_slice(&tag[..tag_bytes]);
    Ok(out)
}

pub fn aes_gcm_decrypt(
    key: &[u8],
    iv: &[u8],
    aad: &[u8],
    tag_length: u8,
    data: &[u8],
) -> Result<Vec<u8>> {
    let tag_bytes = validate_gcm_params(iv, tag_length)?;
    if data.len() < tag_bytes {
        return Err(CryptoError::operation("AES-GCM ciphertext too short"));
    }
    let cipher = AesCipher::new(key)?;
    let mut h = [0u8; 16];
    cipher.encrypt_block(&mut h);
    let j0 = gcm_j0(&h, iv);
    let (ct, tag) = data.split_at(data.len() - tag_bytes);
    let expected = gcm_compute_tag(&cipher, &h, &j0, aad, ct);
    if !bool::from(expected[..tag_bytes].ct_eq(tag)) {
        return Err(CryptoError::operation("AES-GCM authentication failed"));
    }
    let mut pt = ct.to_vec();
    gcm_xor_stream(&cipher, &j0, &mut pt);
    Ok(pt)
}

const AES_KW_IV: [u8; 8] = [0xA6; 8];

/// RFC 3394 AES Key Wrap. Length checks match Chrome 154:
/// `< 16` -> OperationError; non-multiple-of-8 -> DataError.
pub fn aes_kw_wrap(key: &[u8], plaintext: &[u8]) -> Result<Vec<u8>> {
    if plaintext.len() < 16 {
        return Err(CryptoError::operation(
            "The AES-KW input data length is invalid: must be at least 16 bytes",
        ));
    }
    if !plaintext.len().is_multiple_of(8) {
        return Err(CryptoError::data(
            "The AES-KW input data length is invalid: not a multiple of 8 bytes",
        ));
    }
    let cipher = AesCipher::new(key)?;
    let n = plaintext.len() / 8;
    let mut a = AES_KW_IV;
    let mut r: Vec<[u8; 8]> = plaintext.as_chunks::<8>().0.to_vec();
    for j in 0..6u64 {
        for (i, ri) in r.iter_mut().enumerate() {
            let mut b = [0u8; 16];
            b[..8].copy_from_slice(&a);
            b[8..].copy_from_slice(ri);
            cipher.encrypt_block(&mut b);
            let t = (n as u64) * j + (i as u64 + 1);
            let t_bytes = t.to_be_bytes();
            for k in 0..8 {
                a[k] = b[k] ^ t_bytes[k];
            }
            ri.copy_from_slice(&b[8..]);
        }
    }
    let mut out = Vec::with_capacity(8 + plaintext.len());
    out.extend_from_slice(&a);
    for ri in r {
        out.extend_from_slice(&ri);
    }
    Ok(out)
}

pub fn aes_kw_unwrap(key: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>> {
    if ciphertext.len() < 24 || !ciphertext.len().is_multiple_of(8) {
        return Err(CryptoError::operation(
            "The AES-KW input data length is invalid",
        ));
    }
    let cipher = AesCipher::new(key)?;
    let n = ciphertext.len() / 8 - 1;
    let mut a: [u8; 8] = ciphertext[..8].try_into().unwrap();
    let mut r: Vec<[u8; 8]> = ciphertext[8..].as_chunks::<8>().0.to_vec();
    for j in (0..6u64).rev() {
        for i in (0..n).rev() {
            let t = (n as u64) * j + (i as u64 + 1);
            let t_bytes = t.to_be_bytes();
            let mut b = [0u8; 16];
            for k in 0..8 {
                b[k] = a[k] ^ t_bytes[k];
            }
            b[8..].copy_from_slice(&r[i]);
            cipher.decrypt_block(&mut b);
            a.copy_from_slice(&b[..8]);
            r[i].copy_from_slice(&b[8..]);
        }
    }
    if !bool::from(a.ct_eq(&AES_KW_IV)) {
        return Err(CryptoError::operation(
            "AES-KW unwrap integrity check failed",
        ));
    }
    let mut out = Vec::with_capacity(n * 8);
    for ri in r {
        out.extend_from_slice(&ri);
    }
    Ok(out)
}

pub fn pbkdf2_derive(
    hash: HashAlg,
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    length: Option<u32>,
) -> Result<Vec<u8>> {
    if iterations == 0 {
        return Err(CryptoError::operation("PBKDF2 iterations cannot be 0"));
    }
    let Some(bits) = length else {
        return Err(CryptoError::operation("PBKDF2 length is required"));
    };
    if bits % 8 != 0 {
        return Err(CryptoError::operation(
            "PBKDF2 length must be a multiple of 8",
        ));
    }
    if bits == 0 {
        return Ok(Vec::new());
    }
    let mut out = vec![0u8; (bits / 8) as usize];
    match hash {
        HashAlg::Sha1 => pbkdf2::pbkdf2_hmac::<Sha1>(password, salt, iterations, &mut out),
        HashAlg::Sha256 => pbkdf2::pbkdf2_hmac::<Sha256>(password, salt, iterations, &mut out),
        HashAlg::Sha384 => pbkdf2::pbkdf2_hmac::<Sha384>(password, salt, iterations, &mut out),
        HashAlg::Sha512 => pbkdf2::pbkdf2_hmac::<Sha512>(password, salt, iterations, &mut out),
    }
    Ok(out)
}

pub fn hkdf_derive(
    hash: HashAlg,
    ikm: &[u8],
    salt: &[u8],
    info: &[u8],
    length: Option<u32>,
) -> Result<Vec<u8>> {
    let Some(bits) = length else {
        return Err(CryptoError::operation("HKDF length is required"));
    };
    if bits % 8 != 0 {
        return Err(CryptoError::operation(
            "HKDF length must be a multiple of 8",
        ));
    }
    if bits == 0 {
        return Ok(Vec::new());
    }
    let byte_len = (bits / 8) as usize;
    let mut out = vec![0u8; byte_len];
    let ok = match hash {
        HashAlg::Sha1 => hkdf::Hkdf::<Sha1>::new(Some(salt), ikm)
            .expand(info, &mut out)
            .is_ok(),
        HashAlg::Sha256 => hkdf::Hkdf::<Sha256>::new(Some(salt), ikm)
            .expand(info, &mut out)
            .is_ok(),
        HashAlg::Sha384 => hkdf::Hkdf::<Sha384>::new(Some(salt), ikm)
            .expand(info, &mut out)
            .is_ok(),
        HashAlg::Sha512 => hkdf::Hkdf::<Sha512>::new(Some(salt), ikm)
            .expand(info, &mut out)
            .is_ok(),
    };
    if !ok {
        return Err(CryptoError::operation(
            "The length provided for HKDF is too large",
        ));
    }
    Ok(out)
}
