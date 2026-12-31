//! Encoding Standard algorithms and HTML binary-string conversion.
use crate::object::Object;
use base64::{
    Engine, alphabet,
    engine::general_purpose::{GeneralPurpose, NO_PAD, STANDARD},
};
use encoding_rs::{CoderResult, Decoder, DecoderResult, Encoding};

pub fn btoa(text: &[u16]) -> Option<Vec<u16>> {
    let bytes = text
        .iter()
        .copied()
        .map(u8::try_from)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    Some(STANDARD.encode(bytes).encode_utf16().collect())
}

pub fn atob(text: &[u16]) -> Option<Vec<u16>> {
    let bytes = text
        .iter()
        .copied()
        .map(u8::try_from)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    Some(
        forgiving_base64(bytes)?
            .into_iter()
            .map(u16::from)
            .collect(),
    )
}

pub(crate) fn forgiving_base64(mut bytes: Vec<u8>) -> Option<Vec<u8>> {
    // HTML forgiving-base64 accepts missing padding and unused low bits,
    // but not partial padding or whitespace beyond ASCII space/tab/LF/FF/CR.
    const FORGIVING: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        NO_PAD.with_decode_allow_trailing_bits(true),
    );
    bytes.retain(|c| !matches!(c, 9 | 10 | 12 | 13 | 32));
    if bytes.len().is_multiple_of(4) {
        for _ in 0..2 {
            if bytes.last() == Some(&b'=') {
                bytes.pop();
            }
        }
    }
    FORGIVING.decode(bytes).ok()
}

pub fn encoder() -> Object {
    Object::new("TextEncoder", None, ())
}

pub fn encode(text: &[u16]) -> Vec<u8> {
    String::from_utf16_lossy(text).into_bytes()
}

/// read counts UTF-16 code units. A partial UTF-8 scalar must never be written.
pub fn encode_into(text: &[u16], capacity: usize) -> (usize, Vec<u8>) {
    let mut bytes = Vec::with_capacity(text.len().min(capacity));
    let mut read = 0;
    for scalar in char::decode_utf16(text.iter().copied()) {
        let c = scalar.unwrap_or(char::REPLACEMENT_CHARACTER);
        if c.len_utf8() > capacity - bytes.len() {
            break;
        }
        read += c.len_utf16();
        bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
    }
    (read, bytes)
}

pub struct TextDecoder {
    encoding: &'static Encoding,
    pub fatal: bool,
    pub ignore_bom: bool,
    // Only a stream:true call leaves codec state for the next chunk.
    pending: Option<Decoder>,
}

impl TextDecoder {
    pub fn new(label: &[u16], fatal: bool, ignore_bom: bool) -> Option<Self> {
        let label = String::from_utf16_lossy(label);
        let encoding = Encoding::for_label_no_replacement(label.as_bytes())?;
        Some(Self {
            encoding,
            fatal,
            ignore_bom,
            pending: None,
        })
    }

    pub fn create(label: &[u16], fatal: bool, ignore_bom: bool) -> Option<Object> {
        Some(Object::new(
            "TextDecoder",
            None,
            Self::new(label, fatal, ignore_bom)?,
        ))
    }

    pub fn get(object: &mut Object) -> Option<&mut Self> {
        object.borrow("TextDecoder")
    }

    pub fn name(&self) -> String {
        self.encoding.name().to_ascii_lowercase()
    }

    pub fn decode(&mut self, bytes: &[u8], stream: bool) -> Option<Vec<u16>> {
        let mut decoder = self.pending.take().unwrap_or_else(|| {
            if self.ignore_bom {
                self.encoding.new_decoder_without_bom_handling()
            } else {
                self.encoding.new_decoder_with_bom_removal()
            }
        });
        let mut out = vec![0; decoder.max_utf16_buffer_length(bytes.len())?];
        let (valid, written) = if self.fatal {
            let (status, _, n) =
                decoder.decode_to_utf16_without_replacement(bytes, &mut out, !stream);
            (status == DecoderResult::InputEmpty, n)
        } else {
            let (status, _, n, _) = decoder.decode_to_utf16(bytes, &mut out, !stream);
            (status == CoderResult::InputEmpty, n)
        };
        if stream {
            self.pending = Some(decoder);
        }
        out.truncate(written);
        valid.then_some(out)
    }
}

/// Decode XHR response text using BOM sniffing first, then the given charset
/// label, defaulting to UTF-8.
pub fn decode_response_text(bytes: &[u8], charset: Option<&str>) -> String {
    if let Some((encoding, bom_len)) = Encoding::for_bom(bytes) {
        return encoding
            .decode_without_bom_handling(&bytes[bom_len..])
            .0
            .into_owned();
    }
    let encoding = charset
        .and_then(|label| Encoding::for_label(label.as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    encoding.decode_without_bom_handling(bytes).0.into_owned()
}

#[cfg(test)]
mod tests {
    use super::decode_response_text;

    #[test]
    fn decode_response_text_handles_charset_and_bom() {
        assert_eq!(decode_response_text(b"caf\xe9", Some("iso-8859-1")), "café");
        assert_eq!(
            decode_response_text(b"\xef\xbb\xbfhi", Some("iso-8859-1")),
            "hi"
        );
        assert_eq!(decode_response_text(b"hello", None), "hello");
    }
}
