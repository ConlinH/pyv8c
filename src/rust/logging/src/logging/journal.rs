//! Single-writer append-only output for Loguru text and JSON Lines.
pub(super) mod format;

use super::Event;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

pub struct Journal {
    body: File,
    loguru: bool,
    event_buf: Vec<u8>,
    clock: format::Clock,
    failed: bool,
}

impl Journal {
    pub fn open(path: &Path, format_name: &str) -> io::Result<Self> {
        let loguru = match format_name {
            "loguru" => true,
            "jsonl" => false,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "format must be loguru or jsonl",
                ));
            }
        };
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        // The writer is the only process allowed to append while this handle is
        // open. Readers may inspect the ordinary log file at any time.
        #[cfg(windows)]
        let body = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)?;
        #[cfg(unix)]
        let body = {
            use std::os::fd::AsRawFd;
            let file = OpenOptions::new()
                .read(true)
                .append(true)
                .create(true)
                .open(path)?;
            loop {
                if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                    break;
                }
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
            file
        };
        Ok(Self {
            body,
            loguru,
            event_buf: Vec::new(),
            clock: format::Clock::default(),
            failed: false,
        })
    }

    /// Appends ordinary text or one JSON object per line to the configured file.
    pub fn append_buffered(&mut self, events: &[Event]) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other("log writer failed while appending"));
        }
        self.event_buf.clear();
        for event in events {
            if self.loguru {
                self.clock.loguru(&mut self.event_buf, event, false)?;
            } else {
                format::jsonl(&mut self.event_buf, event)?;
            }
        }
        self.failed = true;
        self.body.write_all(&self.event_buf)?;
        self.failed = false;
        Ok(())
    }

    pub fn flush_durable(&self) -> io::Result<()> {
        self.body.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::Journal;
    use crate::logging::{Event, Level};
    use std::collections::BTreeMap;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn event(message: &str) -> Event {
        Event::new(
            Level::Info,
            "test.logging",
            "append",
            1,
            "app.log",
            message,
            BTreeMap::new(),
        )
    }

    #[test]
    fn output_is_plain_append_only_without_index_file() {
        for format in ["loguru", "jsonl"] {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("pyv8c-log-{}-{nonce}.{format}", std::process::id()));
            {
                let mut journal = Journal::open(&path, format).unwrap();
                journal.append_buffered(&[event("first")]).unwrap();
                journal.flush_durable().unwrap();
                assert!(Journal::open(&path, format).is_err());
            }
            {
                let mut journal = Journal::open(&path, format).unwrap();
                journal.append_buffered(&[event("second")]).unwrap();
                journal.flush_durable().unwrap();
            }
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains("first") && text.contains("second"));
            assert!(!path.with_extension(format!("{format}.idx")).exists());
            std::fs::remove_file(path).unwrap();
        }
    }
}
