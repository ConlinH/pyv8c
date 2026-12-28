//! Script subresource integrity is checked on response bytes, before decoding.
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use sha2::{Digest, Sha256, Sha384, Sha512};

fn entry(token: &str) -> Option<(u16, &str)> {
    let (algorithm, value) = token.split_once('-')?;
    let bits = match algorithm {
        "sha256" => 256,
        "sha384" => 384,
        "sha512" => 512,
        _ => return None,
    };
    Some((bits, value.split('?').next()?))
}

pub fn matches(metadata: &str, bytes: &[u8]) -> bool {
    if metadata.is_empty() {
        return true;
    }
    let entries = metadata.split_ascii_whitespace().filter_map(entry);
    // Only the strongest supported algorithm participates. A malformed or
    // unsupported nonempty policy cannot authorize the script.
    let Some(strongest) = entries.clone().map(|(bits, _)| bits).max() else {
        return metadata.trim_ascii().is_empty();
    };
    let actual = match strongest {
        256 => STANDARD_NO_PAD.encode(Sha256::digest(bytes)),
        384 => STANDARD_NO_PAD.encode(Sha384::digest(bytes)),
        _ => STANDARD_NO_PAD.encode(Sha512::digest(bytes)),
    };
    entries
        .filter(|(bits, _)| *bits == strongest)
        .any(|(_, value)| {
            let value = value.trim_end_matches('=');
            value.len() == actual.len()
                && value
                    .bytes()
                    .map(|b| match b {
                        b'-' => b'+',
                        b'_' => b'/',
                        b => b,
                    })
                    .eq(actual.bytes())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strongest_script_digest_wins() {
        let correct = "sha256-ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=";
        assert!(matches(correct, b"abc"));
        assert!(!matches(correct, b"abc\n"));
        assert!(!matches(&format!("{correct} sha384-AAAA"), b"abc"));
        assert!(matches(&format!("sha256-AAAA {correct}"), b"abc"));
        assert!(!matches("unknown-AAAA", b"abc"));
    }
}
