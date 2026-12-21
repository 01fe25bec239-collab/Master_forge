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
/// One request as the chain keeps it. The request names the operation, its
/// caller and the ID, or the key which makes it idempotent. The body holds
/// the time and every other input.
pub(crate) struct Entry {
    request: Vec<u8>,
    body: Vec<u8>,
}
fn field(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u64).to_le_bytes());
    out.extend(bytes);
}
impl Entry {
    pub(crate) fn new(operation: &str, caller: Option<Call>, id: &[u8]) -> Self {
        let (mut request, mut body) = (Vec::new(), Vec::new());
        field(&mut request, operation.as_bytes());
        request.push(caller.is_some() as u8);
        if let Some(c) = caller {
            request.extend(c.actor.bytes());
            request.extend(c.grant.to_le_bytes());
            field(&mut body, &c.now.to_le_bytes());
        }
        request.extend(id);
        Self { request, body }
    }
    pub(crate) fn with(mut self, value: impl AsRef<[u8]>) -> Self {
        field(&mut self.body, value.as_ref());
        self
    }
}
/// The answer of a request. The state digest beside it covers its effects.
pub(super) trait Outcome {
    fn record(&self) -> String {
        "Done".into()
    }
}
impl Outcome for () {}
impl Outcome for ObjectId {}
impl Outcome for Holds {}
impl Outcome for mf_wire::record::Pin {}
impl Outcome for crate::ledger::State {}
impl Outcome for crate::ledger::Answer {
    fn record(&self) -> String {
        format!("{self:?}")
    }
}
impl<T: Outcome> Outcome for (T, bool) {
    fn record(&self) -> String {
        self.0.record()
    }
}
impl Outcome for DecisionReceipt {
    fn record(&self) -> String {
        self.action.name().into()
    }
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
fn link(previous: Digest, sequence: i64, entry: &Entry, outcome: &str, state: Digest) -> Digest {
    let mut h = blake3::Hasher::new();
    h.update(&previous).update(&sequence.to_le_bytes());
    part(&mut h, &entry.request);
    h.update(blake3::hash(&entry.body).as_bytes());
    part(&mut h, outcome.as_bytes());
    h.update(&state);
    *h.finalize().as_bytes()
}
// The settled position beside a reservation is its predecessor. Each local
// transaction carries one request. More would follow in order.
fn reservation(next: Position, entry: &Entry) -> Vec<u8> {
    let mut out = next.sequence.to_le_bytes().to_vec();
    out.extend(next.digest);
    let mut bodies = blake3::Hasher::new();
    part(&mut bodies, &entry.body);
    out.extend(bodies.finalize().as_bytes());
    field(&mut out, &entry.request);
    out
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
        const FIXED: usize = 32 + 8 + 32;
        let meta = self.path.symlink_metadata()?;
        if !meta.is_file() || !(FIXED as u64 + 32..=4096).contains(&meta.len()) {
            return Err(Error::RecoveryOnly);
        }
        let bytes = fs::read(&self.path)?;
        let Some((body, tag)) = bytes.split_last_chunk::<32>() else {
            return Err(Error::RecoveryOnly);
        };
        if body.len() < FIXED
            || blake3::keyed_hash(&self.key, body) != *tag
            || body[..32] != self.identity
        {
            return Err(Error::RecoveryOnly);
        }
        Ok((
            Position {
                sequence: i64::from_le_bytes(body[32..40].try_into().unwrap()),
                digest: body[40..FIXED].try_into().unwrap(),
            },
            body.len() > FIXED,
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
    fn save(&self, pos: Position, pending: &[u8], create: bool) -> Result<()> {
        let mut body = self.identity.to_vec();
        body.extend(pos.sequence.to_le_bytes());
        body.extend(pos.digest);
        body.extend(pending);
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
        let entry = Entry::new("create", None, &[]);
        let outcome = ().record();
        let digest = link(self.identity, 0, &entry, &outcome, state);
        append(&tx, 0, &entry, &outcome, state, digest)?;
        tx.commit()?;
        self.save(
            Position {
                sequence: 0,
                digest,
            },
            &[],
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
        let mut query =
            db.prepare("SELECT seq,request,body,outcome,state,digest FROM prefix ORDER BY seq")?;
        let mut rows = query.query([])?;
        let mut i = 0;
        while let Some(row) = rows.next()? {
            let entry = Entry {
                request: row.get(1)?,
                body: row.get(2)?,
            };
            let next: Digest = row.get(4)?;
            previous = link(previous, i, &entry, &row.get::<_, String>(3)?, next);
            if row.get::<_, i64>(0)? != i
                || previous != row.get::<_, Digest>(5)?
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
    /// Run one request. A refusal rolls its effects back and then takes a
    /// position as an abort, so the chain keeps it as well.
    pub(super) fn update<T: Outcome>(
        &self,
        db: &Connection,
        entry: &Entry,
        effect: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        // Take SQLite's writer slot before the publication lock everywhere.
        let tx = Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
        let _guard = self.lock()?;
        self.verify_locked(&tx)?;
        tx.execute_batch("SAVEPOINT effect")?;
        let result = effect(&tx);
        let outcome = match &result {
            Ok(value) => value.record(),
            Err(e) => {
                tx.execute_batch("ROLLBACK TO effect")?;
                format!("Aborted.{e:?}")
            }
        };
        tx.execute_batch("RELEASE effect")?;
        self.commit_locked(tx, entry, &outcome)?;
        result
    }
    pub(crate) fn commit(&self, tx: Transaction<'_>, entry: &Entry, outcome: &str) -> Result<()> {
        let _guard = self.lock()?;
        self.commit_locked(tx, entry, outcome)
    }
    fn commit_locked(&self, tx: Transaction<'_>, entry: &Entry, outcome: &str) -> Result<()> {
        let previous = self.confirmed.get().ok_or(Error::RecoveryOnly)?;
        if self.blocked.get() || self.read()? != (previous, false) {
            return Err(Error::RecoveryOnly);
        }
        let sequence = previous
            .sequence
            .checked_add(1)
            .ok_or(Error::RecoveryOnly)?;
        let state = snapshot(&tx)?;
        let digest = link(previous.digest, sequence, entry, outcome, state);
        let next = Position { sequence, digest };
        if self.read()? != (previous, false) {
            return Err(Error::RecoveryOnly);
        }
        self.blocked.set(true);
        self.save(previous, &reservation(next, entry), false)?;
        append(&tx, sequence, entry, outcome, state, digest)?;
        tx.commit()?;
        self.save(next, &[], false)?;
        self.blocked.set(false);
        Ok(())
    }
}
fn append(
    tx: &Connection,
    sequence: i64,
    entry: &Entry,
    outcome: &str,
    state: Digest,
    digest: Digest,
) -> Result<()> {
    tx.execute(
        "INSERT INTO prefix VALUES(?,?,?,?,?,?)",
        params![sequence, entry.request, entry.body, outcome, state, digest],
    )?;
    Ok(())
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
        db.execute_batch("CREATE TABLE prefix(seq INTEGER PRIMARY KEY,request BLOB,body BLOB,outcome TEXT,state BLOB,digest BLOB);CREATE TABLE effect(id INTEGER PRIMARY KEY)").unwrap();
        let record = open();
        record.initialize(db.transaction().unwrap()).unwrap();
        let initial = record.position().unwrap();
        let tx = db.transaction().unwrap();
        tx.execute("INSERT INTO effect VALUES(1)", []).unwrap();
        let state = snapshot(&tx).unwrap();
        let entry = Entry::new("effect", None, &[7; 16]).with(b"body");
        let digest = link(initial.digest, 1, &entry, "Done", state);
        let next = Position {
            sequence: 1,
            digest,
        };
        record
            .save(initial, &reservation(next, &entry), false)
            .unwrap();
        // The file alone names the held request, its body and predecessor.
        let held = fs::read(&file).unwrap();
        let mut body = blake3::Hasher::new();
        part(&mut body, &entry.body);
        for part in [
            &initial.digest[..],
            &digest,
            body.finalize().as_bytes(),
            &entry.request,
        ] {
            assert!(held.windows(part.len()).any(|bytes| bytes == part));
        }
        if committed {
            append(&tx, 1, &entry, "Done", state, digest).unwrap();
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
