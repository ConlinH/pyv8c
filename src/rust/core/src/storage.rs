//! Durable Profile state (Cookies and HTTP(S) localStorage) with exclusive
//! directory locking and atomic temp-file + sync + rename commits.
use crate::cookies::PersistedCookie;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};
use url::Url;

pub const PROFILE_STATE_SCHEMA: u32 = 1;
const STATE_FILE: &str = "profile-state.json";
const LOCK_FILE: &str = ".pyv8c.lock";

type StorageSnapshot = Vec<(String, Vec<(Vec<u16>, Vec<u16>)>)>;

#[derive(Serialize, Deserialize)]
struct ProfileStateFile {
    schema_version: u32,
    #[serde(default)]
    cookies: Vec<PersistedCookie>,
    #[serde(default)]
    local_storage: StorageSnapshot,
}

fn active_dirs() -> &'static Mutex<HashSet<PathBuf>> {
    static ACTIVE: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    ACTIVE.get_or_init(Default::default)
}

struct DirLock {
    canonical: PathBuf,
    file: File,
}

impl Drop for DirLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
        active_dirs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.canonical);
    }
}

fn is_http_origin(origin: &str) -> bool {
    Url::parse(origin).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

pub struct ProfilePersistence {
    dir: PathBuf,
    persist_session_cookies: bool,
    lock: Mutex<Option<DirLock>>,
    flush_mutex: Mutex<()>,
}

impl ProfilePersistence {
    pub fn open(
        dir: &Path,
        persist_session_cookies: bool,
    ) -> Result<(Self, Vec<PersistedCookie>, String)> {
        ensure!(
            !dir.as_os_str().is_empty(),
            "user_data_dir must be non-empty"
        );
        if let Ok(meta) = fs::metadata(dir) {
            ensure!(
                meta.is_dir(),
                "user_data_dir is not a directory: {}",
                dir.display()
            );
        }
        fs::create_dir_all(dir)
            .with_context(|| format!("Cannot create user_data_dir: {}", dir.display()))?;
        let canonical = fs::canonicalize(dir)
            .with_context(|| format!("Cannot resolve user_data_dir: {}", dir.display()))?;

        // Intra-process exclusion first (covers symlinks and `..` paths).
        {
            let mut active = active_dirs().lock().unwrap_or_else(|e| e.into_inner());
            if !active.insert(canonical.clone()) {
                bail!(
                    "Profile user_data_dir is already in use: {}",
                    canonical.display()
                );
            }
        }
        let lock_path = canonical.join(LOCK_FILE);
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
        {
            Ok(f) => f,
            Err(e) => {
                active_dirs()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&canonical);
                return Err(e)
                    .with_context(|| format!("Cannot open profile lock: {}", lock_path.display()));
            }
        };
        if let Err(err) = file.try_lock() {
            active_dirs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&canonical);
            return match err {
                std::fs::TryLockError::WouldBlock => {
                    bail!(
                        "Profile user_data_dir is already in use: {}",
                        canonical.display()
                    )
                }
                std::fs::TryLockError::Error(io_err) => Err(io_err).with_context(|| {
                    format!("Cannot lock profile directory: {}", lock_path.display())
                }),
            };
        }
        let guard = DirLock {
            canonical: canonical.clone(),
            file,
        };

        // Load existing state while keeping the lock held; any error drops `guard`.
        let state_path = canonical.join(STATE_FILE);
        let (cookies, storage_json) = match fs::read(&state_path) {
            Err(e) if e.kind() == ErrorKind::NotFound => (Vec::new(), "[]".to_owned()),
            Err(e) => {
                return Err(e).with_context(|| {
                    format!("Cannot read profile state: {}", state_path.display())
                });
            }
            Ok(bytes) => {
                let raw: serde_json::Value = serde_json::from_slice(&bytes).with_context(|| {
                    format!("Cannot read profile state: {}", state_path.display())
                })?;
                let obj = raw.as_object().with_context(|| {
                    format!("Cannot read profile state: {}", state_path.display())
                })?;
                let schema = obj
                    .get("schema_version")
                    .and_then(|v| v.as_u64())
                    .with_context(|| {
                        format!(
                            "Unsupported profile state schema version in {}",
                            state_path.display()
                        )
                    })?;
                if schema != u64::from(PROFILE_STATE_SCHEMA) {
                    bail!("Unsupported profile state schema version: {schema}");
                }
                let parsed: ProfileStateFile = serde_json::from_value(raw).with_context(|| {
                    format!("Cannot read profile state: {}", state_path.display())
                })?;
                let filtered: StorageSnapshot = parsed
                    .local_storage
                    .into_iter()
                    .filter(|(origin, entries)| !entries.is_empty() && is_http_origin(origin))
                    .collect();
                let storage_json =
                    serde_json::to_string(&filtered).context("Cannot serialize localStorage")?;
                (parsed.cookies, storage_json)
            }
        };

        Ok((
            Self {
                dir: canonical,
                persist_session_cookies,
                lock: Mutex::new(Some(guard)),
                flush_mutex: Mutex::new(()),
            },
            cookies,
            storage_json,
        ))
    }

    pub fn persist_session_cookies(&self) -> bool {
        self.persist_session_cookies
    }

    pub fn save(&self, cookies: Vec<PersistedCookie>, local_storage_json: &str) -> Result<()> {
        static NEXT_TMP: AtomicU64 = AtomicU64::new(1);
        let _flush = self.flush_mutex.lock().unwrap_or_else(|e| e.into_inner());
        if self
            .lock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
        {
            bail!("Profile persistence is closed");
        }
        let parsed_storage: StorageSnapshot = serde_json::from_str(local_storage_json)
            .context("Cannot parse exported localStorage snapshot")?;
        let local_storage: StorageSnapshot = parsed_storage
            .into_iter()
            .filter(|(origin, entries)| !entries.is_empty() && is_http_origin(origin))
            .collect();
        let state = ProfileStateFile {
            schema_version: PROFILE_STATE_SCHEMA,
            cookies,
            local_storage,
        };
        let bytes = serde_json::to_vec(&state).context("Cannot serialize profile state")?;
        let tmp_name = format!(
            ".{STATE_FILE}.tmp.{}.{}",
            std::process::id(),
            NEXT_TMP.fetch_add(1, Ordering::Relaxed)
        );
        let tmp_path = self.dir.join(tmp_name);
        let target = self.dir.join(STATE_FILE);

        let write_result = (|| -> Result<()> {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp_path, &target)?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err)
                .with_context(|| format!("Cannot save profile state: {}", target.display()));
        }
        #[cfg(unix)]
        if let Ok(d) = File::open(&self.dir) {
            let _ = d.sync_all();
        }
        Ok(())
    }

    pub fn release(&self) {
        let _flush = self.flush_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.lock.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cookies::CookieJar;
    use std::sync::Arc;
    use std::thread;

    fn temp_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "pyv8c-storage-test-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn roundtrip_session_filter_and_expiry() {
        let dir = temp_dir("roundtrip");
        let url = Url::parse("https://example.test/app").unwrap();
        let jar = CookieJar::default();
        jar.store(&url, true, "perm=1; Path=/; Max-Age=3600; HttpOnly");
        jar.store(&url, true, "sess=2; Path=/");
        jar.store(
            &url,
            true,
            "gone=3; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
        );

        let storage_json = serde_json::to_string(&vec![
            (
                "https://example.test".to_owned(),
                vec![(vec![b'k' as u16], vec![b'v' as u16])],
            ),
            (
                "about:blank".to_owned(),
                vec![(vec![b'x' as u16], vec![b'y' as u16])],
            ),
        ])
        .unwrap();

        // Save with persist_session_cookies = false.
        let (p, _, _) = ProfilePersistence::open(&dir, false).unwrap();
        p.save(jar.export_persisted(false), &storage_json).unwrap();
        p.release();

        let (p2, cookies, loaded_storage) = ProfilePersistence::open(&dir, true).unwrap();
        let jar2 = CookieJar::default();
        jar2.import_persisted(cookies, true);
        assert_eq!(
            jar2.header_for("https://example.test/app", true).unwrap(),
            "perm=1"
        );
        let parsed: StorageSnapshot = serde_json::from_str(&loaded_storage).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0, "https://example.test");

        // Save with persist_session_cookies = true, then reopen with false.
        p2.save(jar.export_persisted(true), &storage_json).unwrap();
        p2.release();

        let (p3, cookies3, _) = ProfilePersistence::open(&dir, true).unwrap();
        let jar3 = CookieJar::default();
        jar3.import_persisted(cookies3.clone(), true);
        assert_eq!(
            jar3.header_for("https://example.test/app", true).unwrap(),
            "perm=1; sess=2"
        );
        let jar3_no_sess = CookieJar::default();
        jar3_no_sess.import_persisted(cookies3, false);
        assert_eq!(
            jar3_no_sess
                .header_for("https://example.test/app", true)
                .unwrap(),
            "perm=1"
        );
        p3.release();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn locking_corrupt_schema_retry_and_concurrency() {
        let dir = temp_dir("lock");
        let (p, _, _) = ProfilePersistence::open(&dir, false).unwrap();
        let via_dotdot = dir.join("..").join(dir.file_name().unwrap());
        let err = ProfilePersistence::open(&via_dotdot, false)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("already in use"), "{err}");

        // Blocking directory at profile-state.json fails save while keeping the lock.
        let target = dir.join(STATE_FILE);
        fs::create_dir(&target).unwrap();
        fs::write(target.join("block"), b"x").unwrap();
        assert!(p.save(vec![], "[]").is_err());
        assert!(ProfilePersistence::open(&dir, false).is_err());
        fs::remove_dir_all(&target).unwrap();

        // Retry succeeds and concurrent saves remain valid JSON.
        let shared = Arc::new(p);
        let mut handles = Vec::new();
        for i in 0..8 {
            let s = shared.clone();
            handles.push(thread::spawn(move || {
                let c = PersistedCookie {
                    name: format!("c{i}"),
                    value: "v".into(),
                    domain: "example.test".into(),
                    host_only: true,
                    path: "/".into(),
                    secure: true,
                    http_only: false,
                    same_site: "lax".into(),
                    expires: Some(cookie::time::OffsetDateTime::now_utc().unix_timestamp() + 3600),
                };
                s.save(vec![c], "[]").unwrap();
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        shared.release();

        // Corrupt JSON preserved and lock released.
        let bad = b"not json";
        fs::write(&target, bad).unwrap();
        assert!(
            ProfilePersistence::open(&dir, false)
                .err()
                .unwrap()
                .to_string()
                .contains("Cannot read")
        );
        assert_eq!(fs::read(&target).unwrap(), bad);

        // Unsupported schema preserved and lock released.
        let future = br#"{"schema_version":999,"cookies":[],"local_storage":[]}"#;
        fs::write(&target, future).unwrap();
        assert!(
            ProfilePersistence::open(&dir, false)
                .err()
                .unwrap()
                .to_string()
                .contains("Unsupported")
        );
        assert_eq!(fs::read(&target).unwrap(), future);

        // After removing bad file, opening succeeds cleanly.
        fs::remove_file(&target).unwrap();
        let (reopened, _, _) = ProfilePersistence::open(&dir, false).unwrap();
        reopened.release();
        let _ = fs::remove_dir_all(&dir);
    }
}
