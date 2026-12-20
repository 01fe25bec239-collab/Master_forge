use super::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Config {
    reader_age: Duration,
    pub(super) segment_limit: Bytes,
}

impl Config {
    pub fn new(max_age_seconds: Option<f64>, segment_limit: Bytes) -> Result<Self> {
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

type Clock = Rc<dyn Fn() -> Instant>;

/// One catalog writer. A reader sees the committed state as of snapshot creation.
pub struct Store {
    pub(super) db: Connection,
    pub(super) files: Files,
    path: PathBuf,
    pub(super) config: Config,
    pub(super) clock: Clock,
    readers: Vec<Weak<Reader>>,
}

struct Reader {
    db: RefCell<Option<Connection>>,
    started: Instant,
    age: Duration,
    clock: Clock,
    domain: i64,
}

impl Reader {
    fn live(&self) -> bool {
        if (self.clock)().duration_since(self.started) > self.age {
            self.db.borrow_mut().take();
            return false;
        }
        true
    }
}

pub struct Snapshot(Rc<Reader>);

impl Snapshot {
    pub(super) fn query<T>(&self, f: impl FnOnce(&Connection, i64) -> Result<T>) -> Result<T> {
        let expired = || error(12, "The snapshot expired. Open a fresh snapshot.");
        if !self.0.live() {
            return Err(expired());
        }
        let value = f(
            self.0.db.borrow().as_ref().ok_or_else(expired)?,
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
        if db
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))
            .map_err(sql)?
            == 0
        {
            let tx = db.transaction().map_err(sql)?;
            tx.execute_batch(include_str!("schema.sql")).map_err(sql)?;
            tx.pragma_update(None, "user_version", 1).map_err(sql)?;
            tx.commit().map_err(sql)?;
        }
        db.execute("INSERT INTO domain(id,scope,owner) VALUES(?,'private','local') ON CONFLICT(id) DO NOTHING",
            [files.domain.raw() as i64]).map_err(sql)?;
        Ok(Self {
            db,
            files,
            path,
            config,
            clock: Rc::new(Instant::now),
            readers: Vec::new(),
        })
    }

    pub(super) fn domain(&self) -> i64 {
        self.files.domain.raw() as i64
    }

    // Even an abandoned reader must release its WAL position as writes continue.
    pub(super) fn reap(&mut self) {
        self.readers
            .retain(|weak| weak.upgrade().is_some_and(|r| r.live()));
    }

    pub fn snapshot(&mut self) -> Result<Snapshot> {
        self.reap();
        let started = (self.clock)();
        let db = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(sql)?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF; BEGIN; SELECT id FROM domain LIMIT 1;").map_err(sql)?;
        let reader = Rc::new(Reader {
            db: RefCell::new(Some(db)),
            started,
            age: self.config.reader_age,
            clock: self.clock.clone(),
            domain: self.domain(),
        });
        self.readers.push(Rc::downgrade(&reader));
        Ok(Snapshot(reader))
    }

    pub fn create_project(&mut self, project: ProjectId) -> Result<()> {
        self.reap();
        self.db
            .execute(
                "INSERT INTO project(domain,external,label,manifest_version) VALUES(?,?,'',1)",
                params![self.domain(), project.raw() as i64],
            )
            .map_err(sql)?;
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
