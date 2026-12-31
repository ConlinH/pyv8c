//! Pure-Rust streaming codecs backing TextEncoderStream, CompressionStream,
//! and DecompressionStream.
use flate2::{
    Compression,
    write::{DeflateDecoder, DeflateEncoder, GzDecoder, GzEncoder, ZlibDecoder, ZlibEncoder},
};
use std::io::Write;

/// Stateful UTF-16 -> UTF-8 streaming encoder that handles surrogate pairs split
/// across chunk boundaries and emits U+FFFD for lone surrogates.
#[derive(Default)]
pub struct StreamingTextEncoder {
    pending_lead: Option<u16>,
}

impl StreamingTextEncoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn encode_chunk(&mut self, units: &[u16]) -> Vec<u8> {
        let mut out = Vec::with_capacity(units.len());
        let mut idx = 0;
        if let Some(lead) = self.pending_lead.take() {
            if let Some(&first) = units.first() {
                if (0xDC00..=0xDFFF).contains(&first) {
                    let combined = 0x10000
                        + (((u32::from(lead) - 0xD800) << 10) | (u32::from(first) - 0xDC00));
                    if let Some(ch) = char::from_u32(combined) {
                        out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                    } else {
                        out.extend_from_slice("\u{FFFD}".as_bytes());
                    }
                    idx = 1;
                } else {
                    out.extend_from_slice("\u{FFFD}".as_bytes());
                }
            } else {
                self.pending_lead = Some(lead);
                return out;
            }
        }
        while idx < units.len() {
            let unit = units[idx];
            if (0xD800..=0xDBFF).contains(&unit) {
                if let Some(&next) = units.get(idx + 1) {
                    if (0xDC00..=0xDFFF).contains(&next) {
                        let combined = 0x10000
                            + (((u32::from(unit) - 0xD800) << 10) | (u32::from(next) - 0xDC00));
                        if let Some(ch) = char::from_u32(combined) {
                            out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                        } else {
                            out.extend_from_slice("\u{FFFD}".as_bytes());
                        }
                        idx += 2;
                    } else {
                        out.extend_from_slice("\u{FFFD}".as_bytes());
                        idx += 1;
                    }
                } else {
                    self.pending_lead = Some(unit);
                    break;
                }
            } else if (0xDC00..=0xDFFF).contains(&unit) {
                out.extend_from_slice("\u{FFFD}".as_bytes());
                idx += 1;
            } else if let Some(ch) = char::from_u32(u32::from(unit)) {
                out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                idx += 1;
            } else {
                out.extend_from_slice("\u{FFFD}".as_bytes());
                idx += 1;
            }
        }
        out
    }

    pub fn flush(&mut self) -> Vec<u8> {
        if self.pending_lead.take().is_some() {
            "\u{FFFD}".as_bytes().to_vec()
        } else {
            Vec::new()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompressionFormat {
    Gzip,
    Deflate,
    DeflateRaw,
}

impl CompressionFormat {
    pub fn parse(label: &str) -> Option<Self> {
        match label {
            "gzip" => Some(Self::Gzip),
            "deflate" => Some(Self::Deflate),
            "deflate-raw" => Some(Self::DeflateRaw),
            _ => None,
        }
    }
}

pub enum StreamingCompressor {
    Gzip(GzEncoder<Vec<u8>>),
    Deflate(ZlibEncoder<Vec<u8>>),
    DeflateRaw(DeflateEncoder<Vec<u8>>),
    Finished,
}

impl StreamingCompressor {
    pub fn new(format: CompressionFormat) -> Self {
        match format {
            CompressionFormat::Gzip => {
                Self::Gzip(GzEncoder::new(Vec::new(), Compression::default()))
            }
            CompressionFormat::Deflate => {
                Self::Deflate(ZlibEncoder::new(Vec::new(), Compression::default()))
            }
            CompressionFormat::DeflateRaw => {
                Self::DeflateRaw(DeflateEncoder::new(Vec::new(), Compression::default()))
            }
        }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<u8>, &'static str> {
        let out = match self {
            Self::Gzip(enc) => {
                enc.write_all(chunk).map_err(|_| "Compression failed")?;
                std::mem::take(enc.get_mut())
            }
            Self::Deflate(enc) => {
                enc.write_all(chunk).map_err(|_| "Compression failed")?;
                std::mem::take(enc.get_mut())
            }
            Self::DeflateRaw(enc) => {
                enc.write_all(chunk).map_err(|_| "Compression failed")?;
                std::mem::take(enc.get_mut())
            }
            Self::Finished => return Err("Compression stream already finished"),
        };
        Ok(out)
    }

    pub fn finish(&mut self) -> Result<Vec<u8>, &'static str> {
        match std::mem::replace(self, Self::Finished) {
            Self::Gzip(enc) => enc.finish().map_err(|_| "Compression finish failed"),
            Self::Deflate(enc) => enc.finish().map_err(|_| "Compression finish failed"),
            Self::DeflateRaw(enc) => enc.finish().map_err(|_| "Compression finish failed"),
            Self::Finished => Ok(Vec::new()),
        }
    }
}

pub enum StreamingDecompressor {
    Gzip(GzDecoder<Vec<u8>>),
    Deflate(ZlibDecoder<Vec<u8>>),
    DeflateRaw(DeflateDecoder<Vec<u8>>),
    Finished,
}

impl StreamingDecompressor {
    pub fn new(format: CompressionFormat) -> Self {
        match format {
            CompressionFormat::Gzip => Self::Gzip(GzDecoder::new(Vec::new())),
            CompressionFormat::Deflate => Self::Deflate(ZlibDecoder::new(Vec::new())),
            CompressionFormat::DeflateRaw => Self::DeflateRaw(DeflateDecoder::new(Vec::new())),
        }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<u8>, &'static str> {
        let out = match self {
            Self::Gzip(dec) => {
                dec.write_all(chunk).map_err(|_| "Invalid gzip data")?;
                std::mem::take(dec.get_mut())
            }
            Self::Deflate(dec) => {
                dec.write_all(chunk).map_err(|_| "Invalid deflate data")?;
                std::mem::take(dec.get_mut())
            }
            Self::DeflateRaw(dec) => {
                dec.write_all(chunk)
                    .map_err(|_| "Invalid deflate-raw data")?;
                std::mem::take(dec.get_mut())
            }
            Self::Finished => return Err("Decompression stream already finished"),
        };
        Ok(out)
    }

    pub fn finish(&mut self) -> Result<Vec<u8>, &'static str> {
        match std::mem::replace(self, Self::Finished) {
            Self::Gzip(dec) => dec.finish().map_err(|_| "Incomplete or corrupt gzip data"),
            Self::Deflate(dec) => dec
                .finish()
                .map_err(|_| "Incomplete or corrupt deflate data"),
            Self::DeflateRaw(dec) => dec
                .finish()
                .map_err(|_| "Incomplete or corrupt deflate-raw data"),
            Self::Finished => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CompressionFormat, StreamingCompressor, StreamingDecompressor, StreamingTextEncoder,
    };

    #[test]
    fn text_encoder_handles_split_and_lone_surrogates() {
        let mut enc = StreamingTextEncoder::new();
        assert_eq!(enc.encode_chunk(&[0xD83D]), Vec::<u8>::new());
        assert_eq!(enc.encode_chunk(&[0xDE00]), vec![0xF0, 0x9F, 0x98, 0x80]);
        assert_eq!(enc.flush(), Vec::<u8>::new());

        assert_eq!(enc.encode_chunk(&[0xDC00]), vec![0xEF, 0xBF, 0xBD]);
        assert_eq!(enc.encode_chunk(&[0xD83D]), Vec::<u8>::new());
        assert_eq!(
            enc.encode_chunk(&[b'A' as u16]),
            vec![0xEF, 0xBF, 0xBD, b'A']
        );
        assert_eq!(enc.encode_chunk(&[0xD83D]), Vec::<u8>::new());
        assert_eq!(enc.flush(), vec![0xEF, 0xBF, 0xBD]);
    }

    #[test]
    fn compression_roundtrips_and_rejects_corrupt_or_truncated() {
        let payloads: &[&[u8]] = &[b"", b"short", &b"hello compression stream ".repeat(500)];
        for format in [
            CompressionFormat::Gzip,
            CompressionFormat::Deflate,
            CompressionFormat::DeflateRaw,
        ] {
            for payload in payloads {
                let mut comp = StreamingCompressor::new(format);
                let mut compressed = Vec::new();
                for ch in payload.chunks(17) {
                    compressed.extend(comp.push(ch).unwrap());
                }
                compressed.extend(comp.finish().unwrap());

                let mut decomp = StreamingDecompressor::new(format);
                let mut out = Vec::new();
                for byte in compressed.chunks(1) {
                    out.extend(decomp.push(byte).unwrap());
                }
                out.extend(decomp.finish().unwrap());
                assert_eq!(&out, payload);

                if !payload.is_empty() {
                    let mut trunc = StreamingDecompressor::new(format);
                    let res = trunc
                        .push(&compressed[..compressed.len() - 1])
                        .and_then(|_| trunc.finish());
                    assert!(res.is_err(), "expected error on truncated {format:?}");
                }
            }

            let mut bad = StreamingDecompressor::new(format);
            let res = bad
                .push(&[0x01, 0x02, 0x03, 0x04])
                .and_then(|_| bad.finish());
            assert!(res.is_err(), "expected error on corrupt {format:?}");
        }
    }
}
