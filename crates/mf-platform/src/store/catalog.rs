use super::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Config {
    reader_age: Duration,
    quota: i64,
    pub(super) segment_limit: Bytes,
}

impl Config {
    pub fn new(
        max_age_seconds: Option<f64>,
        segment_limit: Bytes,
        domain_quota: Bytes,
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
            segment_limit,
        })
    }
}

pub(super) fn sql(_: rusqlite::Error) -> Diagnostic {
    error(
        11,
        "Catalog operation failed. Check the local disk and catalog integrity before retrying.",
    )
}

type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

// Readers may outlive their writer. Keep only weak entries, scoped by canonical
// catalog path, so a replacement writer can release abandoned WAL positions.
static READERS: Mutex<Vec<Weak<Reader>>> = Mutex::new(Vec::new());

/// One catalog writer. A reader sees the committed state as of snapshot creation.
pub struct Store {
    pub(super) db: Connection,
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
    fn live(&self) -> bool {
        if (self.clock)().duration_since(self.started) > self.age {
            self.db.lock().unwrap_or_else(|e| e.into_inner()).take();
            return false;
        }
        true
    }
}

pub struct Snapshot(Arc<Reader>);

impl Snapshot {
    pub(super) fn query<T>(&self, f: impl FnOnce(&Connection, i64) -> Result<T>) -> Result<T> {
        let expired = || error(12, "The snapshot expired. Open a fresh snapshot.");
        if !self.0.live() {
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
        if !self.0.live() {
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
    pub fn open(root: &Path, grant: Grant, config: Config) -> Result<Self> {
        let files = Files::open(root, grant)?;
        let path = root
            .canonicalize()
            .map_err(io_error)?
            .join("catalog.sqlite");
        let mut db = Connection::open(&path).map_err(sql)?;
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
        migration::upgrade(&mut db, &path, files.domain.raw() as i64, config.quota)?;
        commit::write(
            &db,
            "domain",
            "INSERT INTO domain(id,scope,owner,quota_bytes) VALUES(?,'private','local',?) ON CONFLICT(id) DO UPDATE SET quota_bytes=excluded.quota_bytes WHERE quota_bytes<>excluded.quota_bytes",
            [files.domain.raw() as i64, config.quota],
        )?;
        Ok(Self {
            db,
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
    pub(super) fn reap(&mut self) {
        READERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|weak| {
                weak.upgrade()
                    .is_some_and(|r| r.path != self.path || r.live())
            });
    }

    pub fn snapshot(&mut self) -> Result<Snapshot> {
        self.reap();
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
        Ok(Snapshot(reader))
    }

    pub fn create_project(&mut self, project: ProjectId) -> Result<()> {
        self.reap();
        commit::write(
            &self.db,
            "project",
            "INSERT INTO project(domain,external,label,manifest_version) VALUES(?,?,'',1)",
            params![self.domain(), project.raw() as i64],
        )?;
        Ok(())
    }

    pub fn put(
        &mut self,
        spec: ObjectSpec,
        input: impl io::Read,
        limit: Bytes,
    ) -> Result<VerifiedObject> {
        self.files.put(spec, input, limit)
    }
}
