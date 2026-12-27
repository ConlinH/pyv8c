//! Immutable binary snapshots. Slices and structured clones can share a
//! backing allocation; ArrayBuffers returned to script always get a copy.
use crate::object::Object;
use std::{
    ops::Range,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone)]
pub struct Blob {
    data: Arc<Backing>,
    range: Range<usize>,
    mime: Arc<str>,
    file: Option<Arc<File>>,
}

enum Backing {
    Owned(Vec<u8>),
    Shared(Box<dyn AsRef<[u8]> + Send + Sync>),
}
impl Default for Backing {
    fn default() -> Self {
        Self::Owned(Vec::new())
    }
}

impl Default for Blob {
    fn default() -> Self {
        Self::from_bytes(Vec::new(), "")
    }
}

pub struct File {
    pub name: String,
    pub last_modified: i64,
}

impl File {
    pub fn new(name: &[u16], last_modified: Option<f64>) -> Self {
        // FilePropertyBag.lastModified is a Web IDL long long (no Clamp).
        let last_modified = match last_modified {
            Some(ms) => (ms.trunc() % 2f64.powi(64)) as i128 as i64,
            None => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64,
        };
        Self {
            name: String::from_utf16_lossy(name),
            last_modified,
        }
    }
}

fn mime_type(input: &[u16]) -> Arc<str> {
    if input.len() > u16::MAX as usize || input.iter().any(|c| !(0x20..=0x7e).contains(c)) {
        return Arc::from("");
    }
    String::from_utf16_lossy(input).to_ascii_lowercase().into()
}

pub struct BlobBuilder {
    data: Vec<u8>,
    native_endings: bool,
}

impl BlobBuilder {
    pub fn new(native_endings: bool) -> Self {
        Self {
            data: Vec::new(),
            native_endings,
        }
    }

    pub fn push_bytes(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
    }

    pub fn push_text(&mut self, text: &[u16]) {
        // USVString conversion and line-ending normalization are per part.
        // A high surrogate or CR cannot combine with the next part.
        let mut chars = char::decode_utf16(text.iter().copied()).peekable();
        self.data.reserve(text.len());
        while let Some(item) = chars.next() {
            let c = item.unwrap_or(char::REPLACEMENT_CHARACTER);
            if self.native_endings && matches!(c, '\r' | '\n') {
                if c == '\r' {
                    chars.next_if(|next| matches!(next, Ok('\n')));
                }
                self.push_bytes(if cfg!(windows) { b"\r\n" } else { b"\n" });
            } else {
                self.push_bytes(c.encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
    }

    pub fn finish(self, mime: &[u16], file: Option<File>) -> Blob {
        Blob {
            range: 0..self.data.len(),
            data: Arc::new(Backing::Owned(self.data)),
            mime: mime_type(mime),
            file: file.map(Arc::new),
        }
    }
}

impl Blob {
    /// Retain an immutable external allocation through its owning module's
    /// release callback. Writable JS buffers still receive an independent copy.
    pub fn from_shared(value: impl AsRef<[u8]> + Send + Sync + 'static) -> Self {
        let len = value.as_ref().len();
        Self {
            data: Arc::new(Backing::Shared(Box::new(value))),
            range: 0..len,
            mime: Arc::from(""),
            file: None,
        }
    }
    /// Adopt an owned byte snapshot (e.g. a completed response) without a copy.
    pub fn from_bytes(data: Vec<u8>, mime: &str) -> Self {
        BlobBuilder {
            data,
            native_endings: false,
        }
        .finish(&mime.encode_utf16().collect::<Vec<_>>(), None)
    }

    pub fn get(object: &Object) -> Option<&Self> {
        object.data.downcast_ref()
    }

    pub fn into_object(self) -> Object {
        if self.file.is_some() {
            Object::new("File", Some("Blob"), self)
        } else {
            Object::new("Blob", None, self)
        }
    }

    pub fn bytes(&self) -> &[u8] {
        let bytes = match self.data.as_ref() {
            Backing::Owned(bytes) => bytes,
            Backing::Shared(bytes) => bytes.as_ref().as_ref(),
        };
        &bytes[self.range.clone()]
    }

    pub fn text(&self) -> Vec<u16> {
        let bytes = self.bytes();
        let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        String::from_utf8_lossy(bytes).encode_utf16().collect()
    }

    pub fn mime(&self) -> &str {
        &self.mime
    }

    pub fn file(&self) -> Option<&File> {
        self.file.as_deref()
    }

    /// Project immutable bytes as a response Blob without exposing File metadata.
    pub fn into_body(mut self, mime: &str) -> Self {
        self.file = None;
        if !self.mime.eq_ignore_ascii_case(mime) {
            self.mime = mime_type(&mime.encode_utf16().collect::<Vec<_>>());
        }
        self
    }

    /// Wrap this Blob's backing bytes as a File, preserving MIME and an existing
    /// File's lastModified timestamp unless explicitly overridden.
    pub fn as_file(&self, name: &str, last_modified: Option<i64>) -> Self {
        let last_modified = last_modified
            .or_else(|| self.file.as_ref().map(|f| f.last_modified))
            .unwrap_or_else(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as i64
            });
        Self {
            data: Arc::clone(&self.data),
            range: self.range.clone(),
            mime: Arc::clone(&self.mime),
            file: Some(Arc::new(File {
                name: name.to_owned(),
                last_modified,
            })),
        }
    }

    pub fn slice(&self, start: f64, end: f64, mime: &[u16]) -> Self {
        let len = self.range.len();
        let offset = |value: f64| {
            // [Clamp] long long: ties go to even, NaN becomes zero.
            let n = value.round_ties_even() as i64;
            if n < 0 {
                len.saturating_sub(n.unsigned_abs() as usize)
            } else {
                len.min(n as usize)
            }
        };
        let first = self.range.start + offset(start);
        let last = self.range.start + offset(end);
        let (data, range) = if first < last {
            (Arc::clone(&self.data), first..last)
        } else {
            (Arc::default(), 0..0)
        };
        Self {
            data,
            range,
            mime: mime_type(mime),
            file: None,
        }
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Allocation(Vec<u8>, Arc<AtomicUsize>);
    impl AsRef<[u8]> for Allocation {
        fn as_ref(&self) -> &[u8] {
            &self.0
        }
    }
    impl Drop for Allocation {
        fn drop(&mut self) {
            self.1.fetch_add(1, Ordering::SeqCst);
        }
    }
    #[test]
    fn external_snapshot_is_shared_until_the_last_slice_is_released() {
        let releases = Arc::new(AtomicUsize::new(0));
        let blob = Blob::from_shared(Allocation(vec![0, 255, 42, 128], releases.clone()));
        let clone = blob.clone();
        let slice = blob.slice(1.0, 3.0, &[]);
        drop(blob);
        drop(clone);
        assert_eq!(slice.bytes(), &[255, 42]);
        assert_eq!(releases.load(Ordering::SeqCst), 0);
        std::thread::spawn(move || drop(slice)).join().unwrap();
        assert_eq!(releases.load(Ordering::SeqCst), 1);
    }
}
