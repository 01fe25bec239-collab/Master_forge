//! Local authority assumes the installation key and record survived.
//! Rolling both storage and authority back together can go undetected.
use super::*;
use crate::store::Room;
use rusqlite::{Transaction, types::ValueRef};
use std::{
    cell::Cell as Slot,
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
};
type Digest = [u8; 32];
pub(super) type LocalStops = Arc<Mutex<Fences>>;
/// The stops that hold in this process alone, and hold back all other use of it.
/// There are two kinds, and they end in different ways.
#[derive(Default)]
pub(super) struct Fences {
    /// Stops of a node that were answered without the record of authority. The
    /// next request for such a node or for one below it writes the stop first.
    pub(super) answered: BTreeSet<u64>,
    /// Stops that were refused, because the catalog had no room for them. Nothing
    /// was stopped there, so nobody but the caller writes one. Sent again, it goes
    /// the way of any other stop.
    pub(super) refused: BTreeSet<Refused>,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Refused {
    Node(u64),
    Attempt { attempt: u32, epoch: u64 },
}
impl Fences {
    pub(super) fn is_empty(&self) -> bool {
        self.answered.is_empty() && self.refused.is_empty()
    }
    /// Whether anything but this one request waits.
    pub(super) fn has_others(&self, own: Refused) -> bool {
        !self.answered.is_empty() || self.refused.iter().any(|stop| *stop != own)
    }
    pub(super) fn nodes(&self) -> BTreeSet<u64> {
        let refused = self.refused.iter().filter_map(|stop| match stop {
            Refused::Node(node) => Some(*node),
            Refused::Attempt { .. } => None,
        });
        self.answered.iter().copied().chain(refused).collect()
    }
    pub(super) fn attempts(&self) -> impl Iterator<Item = (u32, u64)> + use<> {
        let all: Vec<_> = self.refused.iter().copied().collect();
        all.into_iter().filter_map(|stop| match stop {
            Refused::Attempt { attempt, epoch } => Some((attempt, epoch)),
            Refused::Node(_) => None,
        })
    }
}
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
    room: Room,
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
/// caller and an ID that is never empty. The ID is one of these.
/// - The caller's request ID: decide, publish, seal.
/// - The key which makes the operation idempotent, the record it creates or
///   moves: the grant, proposal, campaign, work, run with its epoch, budget node,
///   assignment with its measurement or fact, the next epoch, the pin or the
///   scope. The root budget has the fixed node 0. A close and an uncertain end
///   of one node are two requests, and so are a stop and the later record of a
///   stop which only a process held.
/// - A fresh ID for each access. It repeats no effect, so a retry is another
///   access.
///
/// The body holds the time and every other input.
pub(crate) struct Entry {
    operation: Operation,
    request: Vec<u8>,
    body: Vec<u8>,
}
fn field(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u64).to_le_bytes());
    out.extend(bytes);
}
/// The operation which a kept request names.
fn operation(request: &[u8]) -> Option<&str> {
    let (length, rest) = request.split_first_chunk::<8>()?;
    let name = rest.get(..usize::try_from(u64::from_le_bytes(*length)).ok()?)?;
    std::str::from_utf8(name).ok()
}
impl Entry {
    pub(crate) fn new(operation: Operation, caller: Option<Call>, id: &[u8]) -> Self {
        debug_assert!(!id.is_empty(), "{operation:?} needs a request ID");
        let (mut request, mut body) = (Vec::new(), Vec::new());
        field(&mut request, operation.name().as_bytes());
        request.push(caller.is_some() as u8);
        if let Some(c) = caller {
            request.extend(c.actor.bytes());
            request.extend(c.grant.to_le_bytes());
            field(&mut body, &c.now.to_le_bytes());
        }
        request.extend(id);
        Self {
            operation,
            request,
            body,
        }
    }
    pub(crate) fn with(mut self, value: impl AsRef<[u8]>) -> Self {
        field(&mut self.body, value.as_ref());
        self
    }
    /// Whether this request may use the space for closing work.
    pub(crate) fn closes(&self) -> bool {
        self.operation.closes()
    }
    /// A grant of only the right to cancel. It closes work if its row is no longer
    /// than the space for one stop allows, and else it is new work.
    pub(crate) fn for_a_stop(mut self) -> Self {
        let row = self.row(&Answered::of("Done", &()));
        if row <= crate::store::CLOSING_ROW {
            self.operation = Operation::GrantCancel;
        }
        self
    }
    /// The bytes of the row which keeps this request with this answer. A row of
    /// the chain has two digests and a short head beside them.
    pub(super) fn row(&self, answered: &Answered) -> u64 {
        let answer = answered.outcome.len().max(32) + answered.result.len();
        (self.request.len() + self.body.len() + answer + 128) as u64
    }
    /// The first receipt of this request, if it has one. A receipt is an answer
    /// which had an effect, and `given` names that answer. Only the time of a
    /// retry may differ, the first field of the body of a caller. If only other
    /// bodies have a receipt under this ID, it is a conflict.
    pub(super) fn receipt<T: Outcome>(&self, db: &Connection, given: &str) -> Result<Option<T>> {
        let name = operation(&self.request).ok_or(Error::RecoveryOnly)?;
        let time = match self.request.get(8 + name.len()) {
            Some(1) => 16,
            _ => 0,
        };
        let kept = db.query_row(
            "SELECT outcome,result,coalesce(substr(body,?3),x'')=?4 AS same FROM chain
            WHERE request=?1 AND outcome=?2 ORDER BY same DESC,seq LIMIT 1",
            params![self.request, given, time as i64 + 1, &self.body[time..]],
            |row| Ok((answered(row, 0)?, row.get::<_, bool>(2)?)),
        );
        let Some((answered, same)) = kept.optional()? else {
            return Ok(None);
        };
        if !same {
            return Err(Error::Conflict);
        }
        let read = answered.recover(name);
        read.and_then(std::result::Result::ok)
            .map(Some)
            .ok_or(Error::RecoveryOnly)
    }
}
fn snapshot(db: &Connection) -> Result<Digest> {
    let mut h = blake3::Hasher::new();
    let mut tables = db.prepare(
        "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT IN
            ('prefix','chain') AND name NOT LIKE 'sqlite_%' ORDER BY name",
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
/// The first form of a link. Catalogs of the first version keep their entries
/// in it. No new entry uses it.
fn first_link(previous: Digest, sequence: i64, command: &[u8], state: Digest) -> Digest {
    let mut h = blake3::Hasher::new();
    h.update(&previous).update(&sequence.to_le_bytes());
    part(&mut h, command);
    h.update(&state);
    *h.finalize().as_bytes()
}
fn link(
    previous: Digest,
    sequence: i64,
    request: &[u8],
    body: &[u8],
    answered: &Answered,
    state: Digest,
) -> Digest {
    let mut h = blake3::Hasher::new_derive_key("mf-platform control link 2");
    h.update(&previous).update(&sequence.to_le_bytes());
    part(&mut h, request);
    h.update(blake3::hash(body).as_bytes());
    part(&mut h, answered.outcome.as_bytes());
    part(&mut h, &answered.result);
    h.update(&state);
    *h.finalize().as_bytes()
}
// The settled position beside a reservation is its predecessor. Each local
// transaction carries one request. More would follow in order. The answer is
// not known yet, so the reservation cannot hold a link.
fn reservation(sequence: i64, entry: &Entry) -> Vec<u8> {
    let mut out = sequence.to_le_bytes().to_vec();
    let mut bodies = blake3::Hasher::new();
    part(&mut bodies, &entry.body);
    out.extend(bodies.finalize().as_bytes());
    field(&mut out, &entry.request);
    out
}
impl Control {
    pub(super) fn new(root: &Path, scope: Scope, l: Local, room: Room) -> Result<Self> {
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
            room,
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
        // The first form ends in a flag and the reserved digest. A present
        // reservation is always longer.
        const FIRST: usize = FIXED + 1 + 32;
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
            match body.len() {
                FIXED => false,
                FIRST => body[FIXED] != 0,
                _ => true,
            },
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
        let entry = Entry::new(Operation::Create, None, &self.identity);
        let digest = append(&tx, 0, self.identity, &entry, &Answered::of("Done", &()))?;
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
        let mut i = 0;
        // The entries of a catalog made by the first version come first. The
        // present chain continues their digest and position.
        for (table, columns) in [
            ("prefix", "command"),
            ("chain", "request,body,outcome,result"),
        ] {
            let mut query = db.prepare(&format!(
                "SELECT seq,digest,state,{columns} FROM {table} ORDER BY seq"
            ))?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let next: Digest = row.get(2)?;
                previous = if table == "prefix" {
                    first_link(previous, i, &row.get::<_, Vec<u8>>(3)?, next)
                } else {
                    let (request, body): (Vec<u8>, Vec<u8>) = (row.get(3)?, row.get(4)?);
                    link(previous, i, &request, &body, &answered(row, 5)?, next)
                };
                if row.get::<_, i64>(0)? != i
                    || previous != row.get::<_, Digest>(1)?
                    || prior.is_some_and(|p| p.sequence == i && p.digest != previous)
                {
                    return Err(Error::RecoveryOnly);
                }
                state = Some(next);
                i += 1;
            }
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
    /// Give back the answer which the chain keeps at one position.
    pub(super) fn recorded<T: Outcome>(
        &self,
        db: &Connection,
        sequence: i64,
    ) -> Result<std::result::Result<T, Refusal>> {
        self.verify(db)?;
        let kept = db.query_row(
            "SELECT outcome,result,request FROM chain WHERE seq=?",
            [sequence],
            |row| Ok((answered(row, 0)?, row.get::<_, Vec<u8>>(2)?)),
        );
        let (answered, request) = kept.optional()?.ok_or(Error::NotFound)?;
        answered
            .recover(operation(&request).ok_or(Error::RecoveryOnly)?)
            .ok_or(Error::RecoveryOnly)
    }
    pub(super) fn update<T: Outcome>(
        &self,
        db: &Connection,
        entry: &Entry,
        effect: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        self.settle(db, entry, effect, Answered::update)
    }
    /// Run one request. Its position is reserved durably before the first
    /// effect, and nothing is answered before that position is settled. A
    /// refusal rolls its effects back and settles the position as an abort. An
    /// effect for which the catalog has no room is refused in the same way.
    pub(crate) fn settle<T, E: From<Error>>(
        &self,
        db: &Connection,
        entry: &Entry,
        effect: impl FnOnce(&Connection) -> std::result::Result<T, E>,
        record: impl Fn(&std::result::Result<T, E>) -> Answered,
    ) -> std::result::Result<T, E> {
        let (reserved, _guard) = self.reserve(db, entry)?;
        let mut result = effect(&reserved.tx);
        let mut answered = record(&result);
        if result.is_ok()
            && !self.fits(
                &reserved.tx,
                reserved.before,
                reserved.sequence,
                entry,
                &answered,
            )?
        {
            result = Err(Error::CatalogFull(entry.operation.purpose()).into());
            answered = record(&result);
        }
        self.conclude(reserved, entry, &answered, result.is_ok())?;
        result
    }
    fn reserve<'a>(&self, db: &'a Connection, entry: &Entry) -> Result<(Reserved<'a>, File)> {
        // Take SQLite's writer slot before the publication lock everywhere.
        // The transaction is empty and only serializes until the reservation.
        let tx = Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
        let guard = self.lock()?;
        self.verify_locked(&tx)?;
        let previous = self.confirmed.get().ok_or(Error::RecoveryOnly)?;
        let sequence = previous
            .sequence
            .checked_add(1)
            .ok_or(Error::RecoveryOnly)?;
        // Refuse a full catalog while nothing is reserved. A request which begins
        // can always be settled, for the row of its longest abort fits.
        let before = Pages::of(&tx)?;
        let abort = Answered::update::<()>(&Err(Error::RecoveryOnly));
        if !entry.operation.closes() && !self.room.is_open(before)
            || !self.fits(&tx, before, sequence, entry, &abort)?
        {
            return Err(Error::CatalogFull(entry.operation.purpose()));
        }
        // Every way out before the settlement leaves the position unresolved.
        self.blocked.set(true);
        self.save(previous, &reservation(sequence, entry), false)?;
        crate::store::cut("after reservation");
        tx.execute_batch("SAVEPOINT effect")?;
        let reserved = Reserved {
            tx,
            previous,
            sequence,
            before,
        };
        Ok((reserved, guard))
    }
    /// Whether the catalog has room for all that the transaction wrote and for the
    /// row of its answer. An ordinary request also spares the closing space.
    fn fits(
        &self,
        tx: &Connection,
        before: Pages,
        sequence: i64,
        entry: &Entry,
        answered: &Answered,
    ) -> Result<bool> {
        let operation = entry.operation;
        let now = with_row(tx, sequence, entry, answered)?;
        Ok((operation.closes() || self.room.spares_closing(now))
            && (!operation.is_bound() || self.room.holds(before, now)))
    }
    fn conclude(
        &self,
        reserved: Reserved<'_>,
        entry: &Entry,
        answered: &Answered,
        keep: bool,
    ) -> Result<()> {
        let Reserved {
            tx,
            previous,
            sequence,
            ..
        } = reserved;
        if !keep {
            tx.execute_batch("ROLLBACK TO effect")?;
        }
        tx.execute_batch("RELEASE effect")?;
        let digest = append(&tx, sequence, previous.digest, entry, answered)?;
        crate::store::cut("before settlement");
        tx.commit()?;
        crate::store::cut("before position");
        self.save(Position { sequence, digest }, &[], false)?;
        crate::store::cut("after position");
        self.blocked.set(false);
        Ok(())
    }
}
/// A local transaction whose position is durably reserved.
struct Reserved<'a> {
    tx: Transaction<'a>,
    previous: Position,
    sequence: i64,
    before: Pages,
}
/// The size of the catalog with the row of one answer.
///
/// This is no effect. It writes only the row which the settlement writes in any
/// case, with empty digests, and takes it back at once. No transaction commits
/// it, so nobody ever sees it, and a kill here leaves nothing behind. No effect
/// of the request runs here.
fn with_row(tx: &Connection, sequence: i64, entry: &Entry, answered: &Answered) -> Result<Pages> {
    tx.execute_batch("SAVEPOINT size")?;
    let empty = Digest::default();
    let pages = insert(tx, sequence, entry, answered, empty, empty).and_then(|()| {
        crate::store::cut("row probe");
        Ok(Pages::of(tx)?)
    });
    tx.execute_batch("ROLLBACK TO size; RELEASE size")?;
    pages
}
fn insert(
    tx: &Connection,
    sequence: i64,
    entry: &Entry,
    answered: &Answered,
    state: Digest,
    digest: Digest,
) -> Result<()> {
    tx.execute(
        "INSERT INTO chain VALUES(?,?,?,?,?,?,?)",
        params![
            sequence,
            entry.request,
            entry.body,
            answered.outcome,
            answered.result,
            state,
            digest
        ],
    )?;
    Ok(())
}
fn answered(row: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Answered> {
    Ok(Answered {
        outcome: row.get(at)?,
        result: row.get(at + 1)?,
    })
}
fn append(
    tx: &Connection,
    sequence: i64,
    previous: Digest,
    entry: &Entry,
    answered: &Answered,
) -> Result<Digest> {
    let state = snapshot(tx)?;
    let digest = link(
        previous,
        sequence,
        &entry.request,
        &entry.body,
        answered,
        state,
    );
    insert(tx, sequence, entry, answered, state, digest)?;
    Ok(digest)
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[test]
fn a_reservation_precedes_every_effect() {
    let root = std::env::temp_dir().join(format!("mf-prefix-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    #[derive(PartialEq, Debug)]
    enum Cut {
        BeforeEffect,
        AfterEffect,
        AfterCommit,
    }
    let bytes = mf_types::Bytes::new;
    let config =
        crate::store::Config::new(Some(1.), bytes(1), bytes(1), bytes(1 << 30), bytes(1 << 20));
    let room = config.unwrap().room;
    for cut in [Cut::BeforeEffect, Cut::AfterEffect, Cut::AfterCommit] {
        let file = root.join(format!("position-{cut:?}"));
        let catalog = root.join(format!("catalog-{cut:?}"));
        let open = || Control {
            path: file.clone(),
            key: [23; 32],
            identity: [31; 32],
            room,
            confirmed: Slot::new(None),
            blocked: Slot::new(false),
        };
        let mut db = Connection::open(&catalog).unwrap();
        db.execute_batch(concat!(
            "CREATE TABLE prefix(seq INTEGER PRIMARY KEY,command BLOB,state BLOB,digest BLOB);",
            "CREATE TABLE effect(id INTEGER PRIMARY KEY);",
            include_str!("../store/chain.sql")
        ))
        .unwrap();
        let record = open();
        record.initialize(db.transaction().unwrap()).unwrap();
        let initial = record.position().unwrap();
        let entry = Entry::new(Operation::Effect, None, &[7; 16]).with(b"body");
        let write = |db: &Connection| {
            // The durable file already names the position, its predecessor,
            // the request and the body, while the catalog is unchanged.
            let held = fs::read(&file).unwrap();
            let mut body = blake3::Hasher::new();
            part(&mut body, &entry.body);
            for part in [
                &initial.digest[..],
                &1i64.to_le_bytes(),
                body.finalize().as_bytes(),
                &entry.request,
            ] {
                assert!(held.windows(part.len()).any(|bytes| bytes == part));
            }
            assert_eq!(record.read(), Ok((initial, true)));
            let count = |table| {
                let query = format!("SELECT count(*) FROM {table}");
                db.query_row(&query, [], |r| r.get::<_, i64>(0)).unwrap()
            };
            assert_eq!((count("effect"), count("chain")), (0, 1));
            if cut == Cut::BeforeEffect {
                panic!("stopped before the effect");
            }
            db.execute("INSERT INTO effect VALUES(1)", [])?;
            if cut == Cut::AfterEffect {
                panic!("stopped after the effect");
            }
            Ok(())
        };
        if cut == Cut::AfterCommit {
            let (reserved, _guard) = record.reserve(&db, &entry).unwrap();
            write(&reserved.tx).unwrap();
            let done = Answered::of("Done", &());
            append(&reserved.tx, 1, initial.digest, &entry, &done).unwrap();
            reserved.tx.commit().unwrap();
        } else {
            let run = std::panic::AssertUnwindSafe(|| record.update(&db, &entry, write));
            std::panic::catch_unwind(run).unwrap_err();
        }
        // Neither this handle nor a new one may use the held position.
        assert_eq!(
            record.update(&db, &entry, |_| Ok(())),
            Err(Error::RecoveryOnly)
        );
        drop(db);
        let db = Connection::open(&catalog).unwrap();
        let restored = open();
        assert_eq!(restored.verify(&db), Err(Error::RecoveryOnly));
        assert_eq!(restored.position(), Some(initial));
        assert_eq!(
            db.query_row("SELECT count(*) FROM effect", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            i64::from(cut == Cut::AfterCommit)
        );
    }
    fs::remove_dir_all(root).unwrap();
}
