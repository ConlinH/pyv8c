//! Per-Realm Crypto / SubtleCrypto wrappers and Web Crypto digest execution.
use crate::bridge::arguments::{Arg, Input, Inputs, Return, Session, result::Read};
use crate::runtime::objects::Cleanup;
use Input::*;
use pyv8c_web::{
    Action, Object,
    primitives::{binary::Blob, crypto},
};
use sha2::{Digest, Sha256, Sha384, Sha512};
use std::collections::HashMap;

const MAX_RANDOM_BYTES: usize = 65_536;
const ALGORITHM: Input = Union(&[ObjectFields(&[("name", Optional(&Text, None))]), Text]);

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
        | ("Crypto", "subtle" | "randomUUID", Get | Method) => match (key, action) {
            ("randomUUID", Method) | ("crypto" | "subtle", Get) => &[],
            _ => return None,
        },
        ("Crypto", "getRandomValues", Method) => &[MutableView],
        ("SubtleCrypto", "digest", Method) => &[ALGORITHM, Union(&[Buffer, View])],
        _ => return None,
    })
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
                return Some(Return::Exception(
                    "QuotaExceededError",
                    "Failed to execute 'getRandomValues' on 'Crypto': The ArrayBufferView's byte length exceeds 65536.",
                ));
            }
            Some(Return::WriteView(crypto::fill_random(len)))
        }
        ("SubtleCrypto", "digest") => {
            let (alg_name, bytes) = match args {
                [Arg::Text(name), Arg::Bytes(bytes)] => (String::from_utf16_lossy(name), *bytes),
                [Arg::Group(1), Arg::Missing, Arg::Bytes(_)] => {
                    return Some(Return::TypeError(
                        "Algorithm: name: Missing required property",
                    ));
                }
                [Arg::Group(1), Arg::Text(name), Arg::Bytes(bytes)] => {
                    (String::from_utf16_lossy(name), *bytes)
                }
                _ => return Some(Return::TypeError("Invalid digest arguments")),
            };
            let digest = match alg_name.to_ascii_uppercase().as_str() {
                "SHA-1" => crypto::sha1(bytes).to_vec(),
                "SHA-256" => Sha256::digest(bytes).to_vec(),
                "SHA-384" => Sha384::digest(bytes).to_vec(),
                "SHA-512" => Sha512::digest(bytes).to_vec(),
                _ => {
                    return Some(Return::Exception(
                        "NotSupportedError",
                        "Failed to execute 'digest' on 'SubtleCrypto': Unrecognized algorithm name",
                    ));
                }
            };
            Some(Return::Deferred(Read::Buffer(Blob::from_bytes(digest, ""))))
        }
        _ => None,
    }
}
