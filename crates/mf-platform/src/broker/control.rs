//! Local authority assumes the installation key and record survived.
//! Rolling both storage and authority back together can go undetected.
use super::*;
use rusqlite::{Transaction, types::ValueRef};
use std::{
    cell::Cell as Slot,
    fs::{self, File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
};
type Digest = [u8; 32];
pub(super) type LocalStops = Arc<Mutex<std::collections::BTreeSet<u64>>>;
#[derive(Clone)]
pub struct Local {
    pub control: PathBuf,
    pub project: PathBuf,
    pub backup: PathBuf,
    pub key: Digest,
    pub store_id: u128,
    pub generation: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub sequence: i64,
    pub digest: Digest,
}
pub(crate) struct Control {
    path: PathBuf,
    key: Digest,
    pub(super) identity: Digest,
    confirmed: Slot<Option<Position>>,
    blocked: Slot<bool>,
}
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::RecoveryOnly
    }
}
fn part(h: &mut blake3::Hasher, bytes: &[u8]) {
    h.update(&(bytes.len() as u64).to_le_bytes()).update(bytes);
}
fn snapshot(db: &Connection) -> Result<Digest> {
    let mut h = blake3::Hasher::new();
    let mut tables = db.prepare(
        "SELECT name FROM sqlite_schema WHERE type='table' AND name!='prefix' AND name
            NOT LIKE 'sqlite_%' ORDER BY name",
    )?;
    for table in tables.query_map([], |r| r.get::<_, String>(0))? {
        let name = table?;
        h.update(b"T");
        part(&mut h, name.as_bytes());
        let mut query = db.prepare(&format!(
            "SELECT * FROM \"{}\" ORDER BY rowid",
            name.replace('"', "\"\"")
        ))?;
        let columns = query.column_count();
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            h.update(b"R");
            for i in 0..columns {
                match row.get_ref(i)? {
                    ValueRef::Null => {
                        h.update(b"N");
                    }
                    ValueRef::Integer(x) => {
                        h.update(b"I").update(&x.to_le_bytes());
                    }
                    ValueRef::Real(x) => {
                        h.update(b"F").update(&x.to_le_bytes());
                    }
                    ValueRef::Text(x) => {
                        h.update(b"T");
                        part(&mut h, x);
                    }
                    ValueRef::Blob(x) => {
                        h.update(b"B");
                        part(&mut h, x);
                    }
                }
            }
        }
    }
    Ok(*h.finalize().as_bytes())
}
fn link(previous: Digest, sequence: i64, command: &[u8], state: Digest) -> Digest {
    let mut h = blake3::Hasher::new();
    h.update(&previous).update(&sequence.to_le_bytes());
    part(&mut h, command);
    h.update(&state);
    *h.finalize().as_bytes()
}
impl Control {
    pub(super) fn new(root: &Path, scope: Scope, l: Local) -> Result<Self> {
        let dir = l.control.canonicalize()?;
        for forbidden in [root, &l.project, &l.backup] {
            if dir.starts_with(forbidden.canonicalize()?) {
                return Err(Error::RecoveryOnly);
            }
        }
        let mut h = blake3::Hasher::new();
        h.update(b"local")
            .update(&scope.domain.raw().to_le_bytes())
            .update(&scope.project.raw().to_le_bytes());
        let path = dir.join(h.finalize().to_hex().as_str());
        h.update(&scope.incarnation.to_le_bytes())
            .update(&l.store_id.to_le_bytes())
            .update(&l.generation.to_le_bytes());
        Ok(Self {
            path,
            key: l.key,
            identity: *h.finalize().as_bytes(),
            confirmed: Slot::new(None),
            blocked: Slot::new(false),
        })
    }
    // The catalog lock follows the directory. Process fences follow the
    // checked scope, incarnation, store and generation at this authority.
    pub(super) fn process_stops(&self) -> LocalStops {
        static STOPS: Mutex<BTreeMap<Digest, LocalStops>> = Mutex::new(BTreeMap::new());
        let mut scopes = STOPS.lock().unwrap_or_else(|e| e.into_inner());
        scopes.retain(|_, stops| {
            Arc::strong_count(stops) > 1
                || !stops.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
        });
        scopes.entry(self.identity).or_default().clone()
    }
    fn read(&self) -> Result<(Position, bool)> {
        let meta = self.path.symlink_metadata()?;
        if !meta.is_file() || meta.len() != 32 + 8 + 32 + 1 + 32 + 32 {
            return Err(Error::RecoveryOnly);
        }
        let bytes = fs::read(&self.path)?;
        if bytes.len() != 137
            || blake3::keyed_hash(&self.key, &bytes[..105]) != bytes[105..]
            || bytes[..32] != self.identity
        {
            return Err(Error::RecoveryOnly);
        }
        Ok((
            Position {
                sequence: i64::from_le_bytes(bytes[32..40].try_into().unwrap()),
                digest: bytes[40..72].try_into().unwrap(),
            },
            bytes[72] != 0,
        ))
    }
    // The directory inode survives atomic replacement of the position file.
    // Normal publication, cleanup and stop delivery share this lock.
    fn lock(&self) -> Result<File> {
        let directory = File::open(self.path.parent().unwrap())?;
        directory.lock()?;
        Ok(directory)
    }
    pub(super) fn clean_staging(&self) -> Result<()> {
        let _guard = self.lock()?;
        let prefix = format!("{}.", self.path.file_name().unwrap().to_string_lossy());
        let dir = self.path.parent().unwrap();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|v| v.strip_prefix(&prefix))
                .and_then(|v| v.strip_suffix(".next"))
            else {
                continue;
            };
            if (crate::store::is_upload(id) || id.parse::<u32>().is_ok())
                && entry.file_type()?.is_file()
            {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }
    fn save(&self, pos: Position, pending: Option<Digest>, create: bool) -> Result<()> {
        let mut body = self.identity.to_vec();
        body.extend(pos.sequence.to_le_bytes());
        body.extend(pos.digest);
        body.push(pending.is_some() as u8);
        body.extend(pending.unwrap_or_default());
        self.publish(&self.path, &body, create)?;
        self.confirmed.set(Some(pos));
        Ok(())
    }

    fn publish(&self, path: &Path, body: &[u8], create: bool) -> Result<()> {
        let tag = blake3::keyed_hash(&self.key, body);
        let temp = self
            .path
            .with_extension(format!("{}.next", crate::store::upload_uuid()?));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(body)?;
        file.write_all(tag.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if create {
            fs::hard_link(&temp, path)?;
            fs::remove_file(temp)?;
        } else {
            fs::rename(temp, path)?;
        }
        File::open(self.path.parent().unwrap())?.sync_all()?;
        Ok(())
    }
    pub(super) fn initialize(&self, tx: Transaction<'_>) -> Result<()> {
        let _guard = self.lock()?;
        if self.path.try_exists()? {
            return Err(Error::Conflict);
        }
        let state = snapshot(&tx)?;
        let digest = link(self.identity, 0, b"create", state);
        tx.execute(
            "INSERT INTO prefix VALUES(0,?,?,?)",
            params![b"create", state, digest],
        )?;
        tx.commit()?;
        self.save(
            Position {
                sequence: 0,
                digest,
            },
            None,
            true,
        )
    }
    pub(super) fn verify(&self, db: &Connection) -> Result<()> {
        let _guard = self.lock()?;
        self.verify_locked(db)
    }
    pub(super) fn deliveries(&self, db: &Connection) -> Result<Vec<u64>> {
        let _guard = self.lock()?;
        self.verify_locked(db)?;
        Ok(db
            .prepare("SELECT node FROM stop_delivery WHERE outcome='Pending'")?
            .query_map([], |row| row.get::<_, i64>(0).map(|n| n as u64))?
            .collect::<rusqlite::Result<_>>()?)
    }
    fn verify_locked(&self, db: &Connection) -> Result<()> {
        if self.blocked.get() {
            return Err(Error::RecoveryOnly);
        }
        self.blocked.set(true);
        let (pos, pending) = self.read()?;
        // Another broker can have extended our tip. Accept that extension
        // only if our exact prior position is still on the verified chain.
        let prior = self.confirmed.get();
        if prior.is_some_and(|p| p.sequence > pos.sequence) {
            return Err(Error::RecoveryOnly);
        }
        if prior.is_none() {
            self.confirmed.set(Some(pos));
        }
        if pending {
            return Err(Error::RecoveryOnly);
        }
        let mut previous = self.identity;
        let mut state = None;
        let mut query = db.prepare("SELECT seq,command,state,digest FROM prefix ORDER BY seq")?;
        let mut rows = query.query([])?;
        let mut i = 0;
        while let Some(row) = rows.next()? {
            let body: Vec<u8> = row.get(1)?;
            let next: Digest = row.get(2)?;
            previous = link(previous, i, &body, next);
            if row.get::<_, i64>(0)? != i
                || previous != row.get::<_, Digest>(3)?
                || prior.is_some_and(|p| p.sequence == i && p.digest != previous)
            {
                return Err(Error::RecoveryOnly);
            }
            state = Some(next);
            i += 1;
        }
        if previous != pos.digest || i - 1 != pos.sequence || state != Some(snapshot(db)?) {
            return Err(Error::RecoveryOnly);
        }
        self.confirmed.set(Some(pos));
        self.blocked.set(false);
        Ok(())
    }
    pub(super) fn position(&self) -> Option<Position> {
        self.confirmed.get()
    }
    pub(super) fn update<T>(
        &self,
        db: &Connection,
        command: &[u8],
        effect: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        // Take SQLite's writer slot before the publication lock everywhere.
        let tx = Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
        let _guard = self.lock()?;
        self.verify_locked(&tx)?;
        let value = effect(&tx)?;
        self.commit_locked(tx, command)?;
        Ok(value)
    }
    pub(crate) fn commit(&self, tx: Transaction<'_>, command: &[u8]) -> Result<()> {
        let _guard = self.lock()?;
        self.commit_locked(tx, command)
    }
    fn commit_locked(&self, tx: Transaction<'_>, command: &[u8]) -> Result<()> {
        let previous = self.confirmed.get().ok_or(Error::RecoveryOnly)?;
        if self.blocked.get() || self.read()? != (previous, false) {
            return Err(Error::RecoveryOnly);
        }
        let sequence = previous
            .sequence
            .checked_add(1)
            .ok_or(Error::RecoveryOnly)?;
        let state = snapshot(&tx)?;
        let digest = link(previous.digest, sequence, command, state);
        if self.read()? != (previous, false) {
            return Err(Error::RecoveryOnly);
        }
        self.blocked.set(true);
        self.save(previous, Some(digest), false)?;
        tx.execute(
            "INSERT INTO prefix VALUES(?,?,?,?)",
            params![sequence, command, state, digest],
        )?;
        tx.commit()?;
        self.save(Position { sequence, digest }, None, false)?;
        self.blocked.set(false);
        Ok(())
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[test]
fn unresolved_before_and_after_local_commit() {
    let root = std::env::temp_dir().join(format!("mf-prefix-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for committed in [false, true] {
        let file = root.join(format!("position-{committed}"));
        let catalog = root.join(format!("catalog-{committed}"));
        let open = || Control {
            path: file.clone(),
            key: [23; 32],
            identity: [31; 32],
            confirmed: Slot::new(None),
            blocked: Slot::new(false),
        };
        let mut db = Connection::open(&catalog).unwrap();
        db.execute_batch("CREATE TABLE prefix(seq INTEGER PRIMARY KEY,command BLOB,state BLOB,digest BLOB);CREATE TABLE effect(id INTEGER PRIMARY KEY)").unwrap();
        let record = open();
        record.initialize(db.transaction().unwrap()).unwrap();
        let initial = record.position().unwrap();
        let tx = db.transaction().unwrap();
        tx.execute("INSERT INTO effect VALUES(1)", []).unwrap();
        let state = snapshot(&tx).unwrap();
        let digest = link(initial.digest, 1, b"effect", state);
        record.save(initial, Some(digest), false).unwrap();
        if committed {
            tx.execute(
                "INSERT INTO prefix VALUES(1,?,?,?)",
                params![b"effect", state, digest],
            )
            .unwrap();
            tx.commit().unwrap();
        } else {
            drop(tx);
        }
        drop(db);
        let db = Connection::open(&catalog).unwrap();
        let restored = open();
        assert_eq!(restored.verify(&db), Err(Error::RecoveryOnly));
        assert_eq!(restored.position(), Some(initial));
        assert_eq!(
            db.query_row("SELECT count(*) FROM effect", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            i64::from(committed)
        );
    }
    fs::remove_dir_all(root).unwrap();
}
