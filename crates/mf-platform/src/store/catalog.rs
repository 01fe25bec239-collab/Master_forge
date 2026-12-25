use super::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, TryLockError, Weak};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Config {
    reader_age: Duration,
    quota: i64,
    /// Explicit quotas for legacy domains with no recorded quota. The
    /// active domain already has the quota passed to Config::new.
    pub migration_quotas: std::collections::BTreeMap<DomainId, Bytes>,
    pub(super) segment_limit: Bytes,
    pub(crate) room: Room,
}

impl Config {
    /// The least `closing_space` in bytes. It holds one stop with its row.
    pub const LEAST_CLOSING_SPACE: u64 = growth::LEAST_CLOSING;

    /// `catalog_limit` counts the whole catalog file, for all domains together.
    /// The last `closing_space` bytes of it are only for writes which stop,
    /// settle or release work or take back a right. Neither has a default.
    ///
    /// Each closing request adds a row, and a stop writes the whole ledger again.
    /// So the space must grow with the work that can be open at one time. The
    /// least one is enough for a single stop in a small scope.
    ///
    /// A request that stores objects is refused before its first byte if the most
    /// that it can add does not fit. That is far more than it usually adds: up to
    /// one page for each object in every index that names it, and little beside.
    /// The refusal says how many bytes that is.
    ///
    /// The catalog file does not keep these two numbers. They bind each handle by
    /// itself, so the caller gives all handles of one file the same ones. A handle
    /// with a smaller limit never lets the file grow, whatever another one did,
    /// and still closes work in its free pages.
    pub fn new(
        max_age_seconds: Option<f64>,
        segment_limit: Bytes,
        domain_quota: Bytes,
        catalog_limit: Bytes,
        closing_space: Bytes,
    ) -> Result<Self> {
        let reader_age = max_age_seconds
            .and_then(|v| Duration::try_from_secs_f64(v).ok())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| {
                error(
                    10,
                    "Invalid reader lifetime. Specify a positive finite number of seconds.",
                )
            })?;
        Ok(Self {
            reader_age,
            quota: i64::try_from(domain_quota.get()).map_err(|_| {
                error(
                    16,
                    "Domain quota exceeds the catalog range. Choose a smaller quota.",
                )
            })?,
            migration_quotas: Default::default(),
            segment_limit,
            room: Room::new(catalog_limit, closing_space)?,
        })
    }
}

pub(super) fn sql(e: rusqlite::Error) -> Diagnostic {
    if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull) {
        return files::volume_full();
    }
    error(
        11,
        "Catalog operation failed. Check the local disk and catalog integrity before retrying.",
    )
}

type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

// Readers may outlive their writer. Keep only weak entries, scoped by canonical
// catalog path, so a replacement writer can release abandoned WAL positions.
static READERS: Mutex<Vec<Weak<Reader>>> = Mutex::new(Vec::new());

static CHANGED: Condvar = Condvar::new();
fn start_timer() -> Result<()> {
    static STARTED: Mutex<bool> = Mutex::new(false);
    let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    if !*started {
        #[cfg(test)]
        {
            use std::sync::atomic::{AtomicBool, Ordering};
            static FAILED: AtomicBool = AtomicBool::new(false);
            if std::env::var_os("MF_FAIL_TIMER_ONCE").is_some()
                && !FAILED.swap(true, Ordering::Relaxed)
            {
                return Err(io_error(io::Error::other("injected timer start failure")));
            }
        }
        std::thread::Builder::new()
            .name("snapshot expiry".into())
            .spawn(expire_idle)
            .map_err(io_error)?;
        *started = true;
    }
    Ok(())
}

// One timer for this process, independent of writer lifetimes. A newly
// registered reader may have an earlier deadline, so recompute on notification.
fn expire_idle() {
    let mut entries = READERS.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let mut next = None;
        entries.retain(|entry| {
            let Some(reader) = entry.upgrade() else {
                return false;
            };
            let Some(left) = reader.reap() else {
                return false;
            };
            next = Some(left.min(next.unwrap_or(left)));
            true
        });
        entries = match next {
            Some(delay) => {
                CHANGED
                    .wait_timeout(entries, delay)
                    .unwrap_or_else(|e| e.into_inner())
                    .0
            }
            None => CHANGED.wait(entries).unwrap_or_else(|e| e.into_inner()),
        };
    }
}

fn reap_path(path: &Path) {
    READERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|entry| {
            entry
                .upgrade()
                .is_some_and(|reader| reader.path != path || reader.reap().is_some())
        });
}

/// One catalog writer. A reader sees the committed state as of snapshot creation.
pub struct Store {
    pub(crate) stop_only: bool,
    pub(crate) control: Option<crate::broker::control::Control>,
    pub(crate) db: Connection,
    pub(super) files: Files,
    path: PathBuf,
    pub(super) config: Config,
    pub(super) clock: Clock,
}

struct Reader {
    path: PathBuf,
    db: Mutex<Option<Connection>>,
    started: Instant,
    age: Duration,
    clock: Clock,
    domain: i64,
}

impl Reader {
    // A long query owns only its connection. Never wait for its mutex
    // while holding the process registry, even during writer-side reaping.
    fn reap(&self) -> Option<Duration> {
        if let Some(left) = self.remaining() {
            return Some(left);
        }
        match self.db.try_lock() {
            Ok(mut db) => db.take(),
            Err(TryLockError::Poisoned(e)) => e.into_inner().take(),
            Err(TryLockError::WouldBlock) => return Some(Duration::from_millis(5)),
        };
        None
    }

    fn remaining(&self) -> Option<Duration> {
        let elapsed = (self.clock)().duration_since(self.started);
        if elapsed > self.age {
            return None;
        }
        Some((self.age - elapsed).saturating_add(Duration::from_nanos(1)))
    }
}

pub struct Snapshot(Arc<Reader>);

impl Snapshot {
    pub(super) fn query<T>(&self, f: impl FnOnce(&Connection, i64) -> Result<T>) -> Result<T> {
        let expired = || error(12, "The snapshot expired. Open a fresh snapshot.");
        if self.0.remaining().is_none() {
            self.0.reap();
            return Err(expired());
        }
        let value = f(
            self.0
                .db
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .ok_or_else(expired)?,
            self.0.domain,
        )?;
        if self.0.remaining().is_none() {
            self.0.reap();
            return Err(expired());
        }
        Ok(value)
    }

    pub fn has_project(&self, project: ProjectId) -> Result<bool> {
        self.query(|db, domain| Ok(project_key(db, domain, project)?.is_some()))
    }
}

pub(super) fn project_key(db: &Connection, domain: i64, project: ProjectId) -> Result<Option<i64>> {
    db.query_row(
        "SELECT id FROM project WHERE domain=? AND external=?",
        params![domain, project.raw() as i64],
        |r| r.get(0),
    )
    .optional()
    .map_err(sql)
}

impl Store {
    /// Open an existing broker-owned directory on a local volume.
    #[cfg(test)]
    pub(crate) fn open(root: &Path, grant: Grant, config: Config) -> Result<Self> {
        Self::connect(root, grant, config, false)
    }
    pub(crate) fn connect(
        root: &Path,
        grant: Grant,
        mut config: Config,
        managed: bool,
    ) -> Result<Self> {
        let (files, stop_only) = if managed {
            Files::managed(root, grant)?
        } else {
            (Files::open(root, grant)?, false)
        };
        let path = root
            .canonicalize()
            .map_err(io_error)?
            .join("catalog.sqlite");
        reap_path(&path);
        let mut db = if stop_only {
            // A second handle cannot create a catalog or run its first migration.
            let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(sql)?;
            db.query_row("SELECT 1 FROM writer_scope", [], |_| Ok(()))
                .map_err(sql)?;
            db
        } else {
            Connection::open(&path).map_err(sql)?
        };
        let mode: String = db
            .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
            .map_err(sql)?;
        if mode != "wal" {
            return Err(error(
                13,
                "WAL unavailable. Choose a local disk supporting WAL.",
            ));
        }
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL; PRAGMA fullfsync=ON; PRAGMA trusted_schema=OFF;").map_err(sql)?;
        let mut quotas = std::mem::take(&mut config.migration_quotas);
        let local = Bytes::new(config.quota as u64);
        let conflict = quotas
            .insert(files.domain, local)
            .is_some_and(|q| q != local);
        migration::upgrade(&mut db, &path, &quotas, conflict, managed, config.room)?;
        if !managed
            || !db
                .query_row("SELECT EXISTS(SELECT 1 FROM writer_scope)", [], |r| {
                    r.get::<_, bool>(0)
                })
                .map_err(sql)?
        {
            let id = files.domain.raw() as i64;
            let known: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM domain WHERE id=?)",
                    [id],
                    |r| r.get(0),
                )
                .map_err(sql)?;
            if known {
                db.execute(
                    "UPDATE domain SET quota_bytes=?2 WHERE id=?1 AND quota_bytes<>?2",
                    [id, config.quota],
                )
                .map_err(sql)?;
            } else {
                commit::write_new(
                    &db,
                    config.room,
                    "domain",
                    "INSERT INTO domain(id,scope,owner,quota_bytes) VALUES(?,'private','local',?)",
                    [id, config.quota],
                )?;
            }
        }
        Ok(Self {
            db,
            control: None,
            stop_only,
            files,
            path,
            config,
            clock: Arc::new(Instant::now),
        })
    }

    pub(super) fn domain(&self) -> i64 {
        self.files.domain.raw() as i64
    }

    // Even an abandoned reader must release its WAL position as writes continue.
    pub(crate) fn reap(&mut self) {
        reap_path(&self.path);
    }

    pub fn snapshot(&mut self) -> Result<Snapshot> {
        self.reap();
        start_timer()?;
        let started = (self.clock)();
        let db = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(sql)?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF; BEGIN; SELECT id FROM domain LIMIT 1;").map_err(sql)?;
        let reader = Arc::new(Reader {
            path: self.path.clone(),
            db: Mutex::new(Some(db)),
            started,
            age: self.config.reader_age,
            clock: self.clock.clone(),
            domain: self.domain(),
        });
        READERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::downgrade(&reader));
        CHANGED.notify_one();
        Ok(Snapshot(reader))
    }

    pub fn create_project(&mut self, project: ProjectId) -> Result<()> {
        self.reap();
        commit::write_new(
            &self.db,
            self.config.room,
            "project",
            "INSERT INTO project(domain,external,label,manifest_version) VALUES(?,?,'',1)",
            params![self.domain(), project.raw() as i64],
        )
    }

    pub fn put(
        &mut self,
        spec: ObjectSpec,
        input: impl io::Read,
        limit: Bytes,
    ) -> Result<VerifiedObject> {
        // Bytes which the catalog may not be able to register are never staged.
        if let Some(full) = self.admit(1, |_| Ok(()))? {
            return Err(catalog_full(full));
        }
        self.put_bytes(spec, input, limit)
    }
    /// Stage bytes for which the catalog has room.
    pub(super) fn put_bytes(
        &mut self,
        spec: ObjectSpec,
        input: impl io::Read,
        limit: Bytes,
    ) -> Result<VerifiedObject> {
        self.files.reserve(spec, self.quota()?)?;
        self.files.put(spec, input, limit)
    }

    pub(super) fn quota(&self) -> Result<u64> {
        self.db
            .query_row(
                "SELECT quota_bytes FROM domain WHERE id=?",
                [self.domain()],
                |r| r.get::<_, i64>(0).map(|quota| quota as u64),
            )
            .map_err(sql)
    }
}
