//! Comprehensive unit tests for pure-Rust WebCrypto primitives and Chrome 154 vectors.
use super::*;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn sha1_and_random_match_expected() {
    assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    assert_eq!(
        hex(&sha1(b"abc")),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    let id = random_uuid();
    assert_eq!(id.len(), 36);
    assert_eq!(id.as_bytes()[14], b'4');
    assert_eq!(fill_random(0).len(), 0);
    assert_eq!(fill_random(32).len(), 32);
}

#[test]
fn aes_ctr_cbc_gcm_kw_and_vectors() {
    // Chrome 154 AES-CTR counter wrap vector (length=8, counter[15]=0xff, 32 zero bytes).
    let ctr_key = import_key(
        KeyFormat::Raw,
        ImportKeyData::Bytes(vec![0u8; 16]),
        ImportParams::AesCtr,
        true,
        usage::ENCRYPT | usage::DECRYPT,
    )
    .unwrap();
    let mut counter = vec![0u8; 16];
    counter[15] = 0xff;
    let ctr_ct = encrypt(
        &CryptParams::AesCtr {
            counter: counter.clone(),
            length: 8,
        },
        &ctr_key,
        &[0u8; 32],
    )
    .unwrap();
    assert_eq!(
        hex(&ctr_ct),
        "f70ddef93ba62588242a0e67d0d645e066e94bd4ef8a2c3b884cfa59ca342b2e"
    );
    assert_eq!(
        decrypt(
            &CryptParams::AesCtr { counter, length: 8 },
            &ctr_key,
            &ctr_ct
        )
        .unwrap(),
        vec![0u8; 32]
    );
    assert_eq!(
        encrypt(
            &CryptParams::AesCtr {
                counter: vec![0u8; 16],
                length: 1
            },
            &ctr_key,
            &[0u8; 33]
        )
        .unwrap_err()
        .name,
        "DataError"
    );

    // AES-192 rejected (Chrome 154 parity).
    assert_eq!(
        generate_key(GenParams::AesGcm { length: 192 }, true, usage::ENCRYPT)
            .err()
            .unwrap()
            .name,
        "OperationError"
    );

    // AES-CBC empty plaintext -> 16 bytes, bad pad -> OperationError.
    let cbc = import_key(
        KeyFormat::Raw,
        ImportKeyData::Bytes(vec![1u8; 16]),
        ImportParams::AesCbc,
        true,
        usage::ENCRYPT | usage::DECRYPT,
    )
    .unwrap();
    let cbc_ct = encrypt(&CryptParams::AesCbc { iv: vec![2u8; 16] }, &cbc, b"").unwrap();
    assert_eq!(cbc_ct.len(), 16);
    assert_eq!(
        decrypt(&CryptParams::AesCbc { iv: vec![2u8; 16] }, &cbc, &cbc_ct).unwrap(),
        b""
    );
    assert_eq!(
        decrypt(&CryptParams::AesCbc { iv: vec![2u8; 16] }, &cbc, &[0u8; 16])
            .unwrap_err()
            .name,
        "OperationError"
    );

    // AES-GCM with 12-byte IV, non-12-byte IV, AAD, tagLength=32/96/128, and tamper rejection.
    let GeneratedKey::Single(gcm) = generate_key(
        GenParams::AesGcm { length: 256 },
        true,
        usage::ENCRYPT | usage::DECRYPT | usage::WRAP_KEY | usage::UNWRAP_KEY,
    )
    .unwrap() else {
        panic!("expected single key")
    };
    for (iv, tag_len) in [
        (vec![3u8; 12], 128u8),
        (vec![4u8; 16], 96u8),
        (vec![5u8; 7], 32u8),
    ] {
        let p = CryptParams::AesGcm {
            iv,
            additional_data: b"aad".to_vec(),
            tag_length: tag_len,
        };
        let mut ct = encrypt(&p, &gcm, b"hello").unwrap();
        assert_eq!(ct.len(), 5 + usize::from(tag_len / 8));
        assert_eq!(decrypt(&p, &gcm, &ct).unwrap(), b"hello");
        ct[0] ^= 1;
        assert_eq!(decrypt(&p, &gcm, &ct).unwrap_err().name, "OperationError");
    }

    // AES-KW wrap/unwrap and length errors.
    let GeneratedKey::Single(kw) = generate_key(
        GenParams::AesKw { length: 256 },
        true,
        usage::WRAP_KEY | usage::UNWRAP_KEY,
    )
    .unwrap() else {
        panic!("expected single key")
    };
    let wrapped = wrap_key(KeyFormat::Raw, &gcm, &kw, &CryptParams::AesKw).unwrap();
    assert_eq!(wrapped.len(), 40);
    let unwrapped = unwrap_key(
        KeyFormat::Raw,
        &wrapped,
        &kw,
        &CryptParams::AesKw,
        ImportParams::AesGcm,
        true,
        usage::ENCRYPT,
    )
    .unwrap();
    let ExportResult::Bytes(orig) = export_key(KeyFormat::Raw, &gcm).unwrap() else {
        panic!()
    };
    let ExportResult::Bytes(got) = export_key(KeyFormat::Raw, &unwrapped).unwrap() else {
        panic!()
    };
    assert_eq!(orig, got);
    let bad_len_key = import_key(
        KeyFormat::Raw,
        ImportKeyData::Bytes(vec![9u8; 20]),
        ImportParams::Hmac {
            hash: HashAlg::Sha256,
            length: None,
        },
        true,
        usage::SIGN,
    )
    .unwrap();
    assert_eq!(
        wrap_key(KeyFormat::Raw, &bad_len_key, &kw, &CryptParams::AesKw)
            .unwrap_err()
            .name,
        "DataError"
    );
    let short_key = import_key(
        KeyFormat::Raw,
        ImportKeyData::Bytes(vec![9u8; 8]),
        ImportParams::Hmac {
            hash: HashAlg::Sha256,
            length: None,
        },
        true,
        usage::SIGN,
    )
    .unwrap();
    assert_eq!(
        wrap_key(KeyFormat::Raw, &short_key, &kw, &CryptParams::AesKw)
            .unwrap_err()
            .name,
        "OperationError"
    );
}

#[test]
fn hmac_pbkdf2_hkdf_vectors() {
    let GeneratedKey::Single(hkey) = generate_key(
        GenParams::Hmac {
            hash: HashAlg::Sha256,
            length: None,
        },
        true,
        usage::SIGN | usage::VERIFY,
    )
    .unwrap() else {
        panic!()
    };
    assert_eq!(
        hkey.algorithm,
        KeyAlgorithm::Hmac {
            hash: HashAlg::Sha256,
            length: 512
        }
    );
    let sig = sign(&SignParams::Hmac, &hkey, b"msg").unwrap();
    assert!(verify(&SignParams::Hmac, &hkey, &sig, b"msg").unwrap());
    assert!(!verify(&SignParams::Hmac, &hkey, &sig, b"tampered").unwrap());

    let pb = import_key(
        KeyFormat::Raw,
        ImportKeyData::Bytes(b"password".to_vec()),
        ImportParams::Pbkdf2,
        false,
        usage::DERIVE_BITS | usage::DERIVE_KEY,
    )
    .unwrap();
    let pb_out = derive_bits(
        &DeriveParams::Pbkdf2 {
            salt: b"salt".to_vec(),
            iterations: 1000,
            hash: HashAlg::Sha256,
        },
        &pb,
        Some(256),
    )
    .unwrap();
    assert_eq!(
        hex(&pb_out),
        "632c2812e46d4604102ba7618e9d6d7d2f8128f6266b4a03264d2a0460b7dcb3"
    );

    let hk = import_key(
        KeyFormat::Raw,
        ImportKeyData::Bytes(vec![0x0b; 22]),
        ImportParams::Hkdf,
        false,
        usage::DERIVE_BITS | usage::DERIVE_KEY,
    )
    .unwrap();
    let hk_out = derive_bits(
        &DeriveParams::Hkdf {
            hash: HashAlg::Sha256,
            salt: vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
            info: vec![0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9],
        },
        &hk,
        Some(42 * 8),
    )
    .unwrap();
    assert_eq!(
        hex(&hk_out),
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
    );
}

#[test]
fn ec_ed25519_x25519_roundtrips() {
    for curve in [NamedCurve::P256, NamedCurve::P384, NamedCurve::P521] {
        let GeneratedKey::Pair { public, private } = generate_key(
            GenParams::Ecdsa { named_curve: curve },
            false,
            usage::SIGN | usage::VERIFY,
        )
        .unwrap() else {
            panic!()
        };
        assert!(public.extractable);
        assert!(!private.extractable);
        let sig = sign(
            &SignParams::Ecdsa {
                hash: HashAlg::Sha256,
            },
            &private,
            b"hello",
        )
        .unwrap();
        assert_eq!(sig.len(), curve.field_bytes() * 2);
        assert!(
            verify(
                &SignParams::Ecdsa {
                    hash: HashAlg::Sha256
                },
                &public,
                &sig,
                b"hello"
            )
            .unwrap()
        );
        assert!(
            !verify(
                &SignParams::Ecdsa {
                    hash: HashAlg::Sha256
                },
                &public,
                &sig,
                b"nope"
            )
            .unwrap()
        );

        let GeneratedKey::Pair {
            public: apub,
            private: apriv,
        } = generate_key(
            GenParams::Ecdh { named_curve: curve },
            true,
            usage::DERIVE_BITS,
        )
        .unwrap()
        else {
            panic!()
        };
        let bits = derive_bits(&DeriveParams::Ecdh { public: apub }, &apriv, Some(13)).unwrap();
        assert_eq!(bits.len(), 2);
        assert_eq!(bits[1] & 0x07, 0);
    }

    let GeneratedKey::Pair {
        public: ed_pub,
        private: ed_priv,
    } = generate_key(GenParams::Ed25519, true, usage::SIGN | usage::VERIFY).unwrap()
    else {
        panic!()
    };
    let ed_sig = sign(&SignParams::Ed25519, &ed_priv, b"ed-msg").unwrap();
    assert!(verify(&SignParams::Ed25519, &ed_pub, &ed_sig, b"ed-msg").unwrap());
    let ExportResult::Bytes(ed_spki) = export_key(KeyFormat::Spki, &ed_pub).unwrap() else {
        panic!()
    };
    let ExportResult::Bytes(ed_pkcs8) = export_key(KeyFormat::Pkcs8, &ed_priv).unwrap() else {
        panic!()
    };
    assert_eq!(ed_spki.len(), 44);
    assert_eq!(ed_pkcs8.len(), 48);
    let _ = import_key(
        KeyFormat::Spki,
        ImportKeyData::Bytes(ed_spki),
        ImportParams::Ed25519,
        true,
        usage::VERIFY,
    )
    .unwrap();
    let _ = import_key(
        KeyFormat::Pkcs8,
        ImportKeyData::Bytes(ed_pkcs8),
        ImportParams::Ed25519,
        true,
        usage::SIGN,
    )
    .unwrap();

    let GeneratedKey::Pair {
        public: x_pub,
        private: x_priv,
    } = generate_key(GenParams::X25519, true, usage::DERIVE_BITS).unwrap()
    else {
        panic!()
    };
    let x_bits = derive_bits(&DeriveParams::X25519 { public: x_pub }, &x_priv, None).unwrap();
    assert_eq!(x_bits.len(), 32);
}

#[test]
fn rsa_pkcs1_pss_oaep_binary_label_and_jwk() {
    let GeneratedKey::Pair { public, private } = generate_key(
        GenParams::RsaOaep {
            modulus_length: 1024,
            public_exponent: vec![1, 0, 1],
            hash: HashAlg::Sha256,
        },
        true,
        usage::ENCRYPT | usage::DECRYPT | usage::WRAP_KEY | usage::UNWRAP_KEY,
    )
    .unwrap() else {
        panic!()
    };
    // Non-UTF-8 binary label works identically to Chrome.
    let label = vec![0xff, 0xfe, 0x00, 0x80];
    let ct = encrypt(
        &CryptParams::RsaOaep {
            label: label.clone(),
        },
        &public,
        b"secret-payload",
    )
    .unwrap();
    assert_eq!(
        decrypt(&CryptParams::RsaOaep { label }, &private, &ct).unwrap(),
        b"secret-payload"
    );
    let ExportResult::Jwk(priv_jwk) = export_key(KeyFormat::Jwk, &private).unwrap() else {
        panic!()
    };
    let parsed = jwk::parse_jwk_json(&priv_jwk).unwrap();
    let reimp = import_key(
        KeyFormat::Jwk,
        ImportKeyData::Jwk(Box::new(parsed)),
        ImportParams::RsaOaep {
            hash: HashAlg::Sha256,
        },
        true,
        usage::DECRYPT,
    )
    .unwrap();
    assert_eq!(
        decrypt(
            &CryptParams::RsaOaep {
                label: vec![0xff, 0xfe, 0x00, 0x80]
            },
            &reimp,
            &ct
        )
        .unwrap(),
        b"secret-payload"
    );

    let GeneratedKey::Pair {
        public: pss_pub,
        private: pss_priv,
    } = generate_key(
        GenParams::RsaPss {
            modulus_length: 1024,
            public_exponent: vec![1, 0, 1],
            hash: HashAlg::Sha256,
        },
        true,
        usage::SIGN | usage::VERIFY,
    )
    .unwrap()
    else {
        panic!()
    };
    let sig = sign(&SignParams::RsaPss { salt_length: 20 }, &pss_priv, b"pss").unwrap();
    assert!(
        verify(
            &SignParams::RsaPss { salt_length: 20 },
            &pss_pub,
            &sig,
            b"pss"
        )
        .unwrap()
    );
    assert!(
        !verify(
            &SignParams::RsaPss { salt_length: 20 },
            &pss_pub,
            &sig,
            b"bad"
        )
        .unwrap()
    );
}
