//! The only way to the catalog and the store for a caller.
mod access;
pub(crate) mod control;
mod operation;
pub(crate) mod outcome;
pub use crate::store::Purpose;
use crate::{
    authority::{Call, Permit, Right, Scope, check, standing},
    store::{Config, Pages, Store, VerifiedObject, catalog_full},
};
use access::fresh;
pub use access::{Disclosed, Listing, Segments};
use control::Entry;
pub use control::{Local, Position};
use mf_types::{ObjectId, RequestId};
pub(crate) use operation::Operation;
use outcome::Answered;
pub use outcome::{Outcome, Refusal};
use rusqlite::{Connection, OptionalExtension, params};
use std::{collections::BTreeMap, path::Path};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NotFound,
    Conflict,
    Unavailable,
    RecoveryOnly,
    /// The catalog file has no room for this write, which had no effect.
    CatalogFull(Purpose),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotFound => "Nothing to see here. Check the ID and your rights.",
            Self::Conflict => "The request does not fit the current state. Read the state again.",
            Self::Unavailable => "The store could not do this. Check the local disk and retry.",
            Self::RecoveryOnly => {
                "This scope waits for recovery. Until then work can only be stopped."
            }
            Self::CatalogFull(purpose) => return f.write_str(&catalog_full(*purpose).message),
        })
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Unavailable
    }
}
impl From<mf_types::Diagnostic> for Error {
    fn from(e: mf_types::Diagnostic) -> Self {
        // The store alone refuses only new work.
        if e.code == catalog_full(Purpose::New).code {
            return Self::CatalogFull(Purpose::New);
        }
        Self::Unavailable
    }
}

/// One trusted controller for a single project and catalog incarnation.
pub struct Broker {
    store: Store,
    scope: Scope,
    stops: control::LocalStops,
    cache: Option<(ObjectId, std::ops::Range<u64>, Vec<u8>)>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cell {
    pub generation: u64,
    pub object: Option<ObjectId>,
}
/// Synthetic validator input. Each map entry binds one expected parent to its replacement.
#[derive(Clone)]
pub struct Proposal {
    pub id: u64,
    pub policy: u64,
    pub evidence_epoch: u64,
    pub deadline: u64,
    pub cells: BTreeMap<u64, (Cell, Vec<u8>)>,
    pub evidence: Vec<u8>,
}
/// A registered proposal. It names the bytes of every cell and of the evidence,
/// and the store keeps those bytes pinned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    id: u64,
    policy: u64,
    evidence_epoch: u64,
    deadline: u64,
    cells: BTreeMap<u64, (Cell, ObjectId)>,
    evidence: ObjectId,
    binding: [u8; 32],
}
impl Review {
    fn of(scope: Scope, c: Call, p: &Proposal) -> Self {
        let blob = |bytes: &[u8]| mf_types::ObjectType::BLOB.id_of(bytes);
        let cells = p.cells.iter();
        let mut review = Self {
            id: p.id,
            policy: p.policy,
            evidence_epoch: p.evidence_epoch,
            deadline: p.deadline,
            cells: cells
                .map(|(&id, (prior, data))| (id, (*prior, blob(data))))
                .collect(),
            evidence: blob(&p.evidence),
            binding: [0; 32],
        };
        review.binding = review.bind(scope, c);
        review
    }
    /// The binding of this content for one caller and scope.
    fn bind(&self, scope: Scope, c: Call) -> [u8; 32] {
        let mut hash = blake3::Hasher::new();
        for n in [
            scope.domain.raw(),
            scope.project.raw(),
            scope.incarnation,
            self.id,
            self.policy,
            self.evidence_epoch,
            self.deadline,
        ] {
            hash.update(&n.to_le_bytes());
        }
        hash.update(&c.actor.bytes()).update(&c.grant.to_le_bytes());
        hash.update(self.evidence.as_bytes());
        for (id, (expected, object)) in &self.cells {
            let prior = expected.object.unwrap_or(ObjectId::from_bytes([0; 32]));
            hash.update(&id.to_le_bytes())
                .update(&expected.generation.to_le_bytes())
                .update(&[u8::from(expected.object.is_some())])
                .update(prior.as_bytes())
                .update(object.as_bytes());
        }
        *hash.finalize().as_bytes()
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Accept,
    Reject,
    Modify,
    Cancel,
}
impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Accept => "Accepted",
            Self::Reject => "Rejected",
            Self::Modify => "Modified",
            Self::Cancel => "Cancelled",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionReceipt {
    pub request: RequestId,
    pub action: Action,
    pub cells: BTreeMap<u64, Cell>,
}
fn current(db: &Connection, id: u64) -> Result<Cell> {
    Ok(db
        .query_row(
            "SELECT generation,digest FROM cell WHERE id=?",
            [id as i64],
            read_cell,
        )
        .optional()?
        .unwrap_or_default())
}
fn read_cell(r: &rusqlite::Row<'_>) -> rusqlite::Result<Cell> {
    Ok(Cell {
        generation: r.get::<_, i64>(0)? as u64,
        object: r.get::<_, Option<[u8; 32]>>(1)?.map(ObjectId::from_bytes),
    })
}
fn validate(db: &Connection, p: &Review, c: Call) -> Result<()> {
    if c.now >= p.deadline
        || p.cells.is_empty()
        || p.evidence == mf_types::ObjectType::BLOB.id_of(&[])
        || !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM writer_scope WHERE policy=? AND evidence=?)",
            params![p.policy as i64, p.evidence_epoch as i64],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(Error::Conflict);
    }
    for (&id, (expected, _)) in &p.cells {
        if current(db, id)? != *expected {
            return Err(Error::Conflict);
        }
    }
    Ok(())
}
/// Give back the receipt of an identical request. It issues nothing again, and
/// only a caller who may read today gets it.
fn repeated<T: Outcome>(db: &Connection, c: Call, entry: &Entry, given: &str) -> Result<Option<T>> {
    let kept = entry.receipt(db, given)?;
    if kept.is_some() {
        check(db, c, Right::Read)?;
    }
    Ok(kept)
}
/// Whether this caller already registered exactly this proposal.
fn reviewed(db: &Connection, p: &Review, c: Call) -> Result<bool> {
    let stored = db
        .query_row(
            "SELECT binding, grant_id FROM proposal WHERE id=?",
            [p.id as i64],
            |r| Ok((r.get::<_, [u8; 32]>(0)?, r.get::<_, [u8; 16]>(1)?)),
        )
        .optional()?;
    match stored {
        None => Ok(false),
        Some((_, owner)) if owner != c.grant.to_le_bytes() => Err(Error::NotFound),
        Some((stored, _)) if stored != p.binding => Err(Error::Conflict),
        Some(_) => Ok(true),
    }
}
impl Broker {
    pub fn create(root: &Path, scope: Scope, config: Config, local: Local) -> Result<Self> {
        Self::connect(root, scope, config, local, true)
    }
    pub fn open(root: &Path, scope: Scope, config: Config, local: Local) -> Result<Self> {
        Self::connect(root, scope, config, local, false)
    }
    fn connect(
        root: &Path,
        scope: Scope,
        config: Config,
        local: Local,
        create: bool,
    ) -> Result<Self> {
        let room = config.room;
        let control = control::Control::new(root, scope, local, room)?;
        let mut store = Store::managed(root, scope.domain, config)?;
        let ids = params![
            scope.domain.raw() as i64,
            scope.project.raw() as i64,
            scope.incarnation as i64,
            control.identity,
        ];
        if create {
            let tx = store.db.transaction()?;
            // The first rows go into the pages which each table already has.
            if !room.is_open(Pages::of(&tx)?) {
                return Err(Error::CatalogFull(Purpose::New));
            }
            if tx.execute(
                "INSERT OR IGNORE INTO writer_scope VALUES(1,?,?,?,1,1,?)",
                ids,
            )? != 1
            {
                return Err(Error::Conflict);
            }
            control.clean_staging()?;
            control.initialize(tx)?;
        } else if !store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM writer_scope WHERE domain=? AND project=? AND
            incarnation=? AND identity=?)",
            ids,
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::NotFound);
        } else if control.verify(&store.db).is_ok() {
            control.clean_staging()?;
        }
        let stops = control.process_stops();
        store.control = Some(control);
        Ok(Self {
            store,
            scope,
            stops,
            cache: None,
        })
    }
    fn local_stops(&self) -> std::sync::MutexGuard<'_, control::Fences> {
        self.stops.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// JOIN: pending supervisor requests. Without verified authority, only
    /// process-local fences are available and ordinary use remains blocked.
    pub fn recovery_stops(&self) -> impl Iterator<Item = (Scope, u64)> + '_ {
        let mut pending = self.local_stops().nodes();
        if let Some(control) = &self.store.control
            && let Ok(nodes) = control.deliveries(&self.store.db)
        {
            pending.extend(nodes);
        }
        pending.into_iter().map(|n| (self.scope, n))
    }
    /// The attempts, each with its epoch, whose stop found no room in the catalog.
    /// Each one holds back this process until its report is sent again.
    pub fn recovery_attempts(&self) -> impl Iterator<Item = (Scope, u32, u64)> + '_ {
        let attempts = self.local_stops().attempts();
        attempts.map(|(attempt, epoch)| (self.scope, attempt, epoch))
    }
    fn control(&self) -> Result<&control::Control> {
        self.store.control.as_ref().ok_or(Error::RecoveryOnly)
    }
    fn ready(&self) -> Result<()> {
        self.available()?;
        self.control()?.verify(&self.store.db)
    }
    // Everything but the chain, for a use which verifies the chain itself.
    fn available(&self) -> Result<()> {
        if !self.local_stops().is_empty() {
            return Err(Error::RecoveryOnly);
        }
        self.writable()
    }
    // The same without the local stops, for a request that helps to end them.
    fn writable(&self) -> Result<()> {
        if self.store.stop_only {
            return Err(Error::RecoveryOnly);
        }
        self.store.verify_pins().map_err(|_| Error::RecoveryOnly)
    }
    pub fn position(&self) -> Option<Position> {
        self.store.control.as_ref()?.position()
    }
    /// Give back the full answer kept at one position, or its full refusal. A
    /// position whose operation gives no `T` is an error. This is for the
    /// controller itself and discloses to no caller.
    pub fn recorded<T: Outcome>(&self, sequence: i64) -> Result<std::result::Result<T, Refusal>> {
        self.control()?.recorded(&self.store.db, sequence)
    }
    /// Issue one grant. A retry changes nothing, and succeeds only while the
    /// grant still stands. A short grant of only the right to cancel passes a
    /// local stop, for every old grant can have ended, and somebody must still be
    /// able to send that stop again.
    pub fn grant(&mut self, c: Call, permit: Permit) -> Result<()> {
        let entry = permit.entry(c);
        if entry.closes() {
            self.writable()?;
            self.control()?.verify(&self.store.db)?;
        } else {
            self.ready()?;
        }
        self.control()?.update(&self.store.db, &entry, |db| {
            if entry.receipt::<()>(db, "Done")?.is_some() {
                return standing(db, c);
            }
            permit.issue(db, c)
        })
    }
    /// Withdraw one grant and all below it. A grant is withdrawn once, so a retry
    /// changes nothing. A missing grant is refused, for a success would stand in
    /// the way of the withdrawal when that grant is issued later.
    pub fn revoke(&mut self, id: u128) -> Result<()> {
        self.ready()?;
        let entry = Entry::new(Operation::Revoke, None, &id.to_le_bytes());
        self.control()?.update(&self.store.db, &entry, |db| {
            if entry.receipt::<()>(db, "Done")?.is_some() {
                return Ok(());
            }
            if !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM permission WHERE id=?)",
                [id.to_le_bytes()],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(Error::NotFound);
            }
            db.execute(
                "WITH RECURSIVE withdrawn(id) AS (SELECT ? UNION SELECT p.id FROM permission p
            JOIN withdrawn w ON p.parent=w.id) UPDATE permission SET revoked=1 WHERE id IN
            withdrawn",
                [id.to_le_bytes()],
            )?;
            db.execute(
                "UPDATE proposal SET status='Cancelled' WHERE status='Pending' AND grant_id IN
            (SELECT id FROM permission WHERE revoked=1)",
                [],
            )?;
            Ok(())
        })
    }
    pub fn review(&mut self, c: Call, p: &Proposal) -> Result<Review> {
        self.ready()?;
        let db = &self.store.db;
        check(db, c, Right::WriteNew)?;
        check(db, c, Right::Read)?;
        let review = Review::of(self.scope, c, p);
        // Stage outside the transaction, and only for a proposal that is new
        // and current. The transaction below decides and records the answer.
        let fresh =
            matches!(reviewed(db, &review, c), Ok(false)) && validate(db, &review, c).is_ok();
        let entry =
            Entry::new(Operation::Review, Some(c), &p.id.to_le_bytes()).with(review.binding);
        let mut objects = Vec::new();
        if fresh {
            let cells = p.cells.values().map(|(_, data)| data.as_slice());
            let parts = std::iter::once(p.evidence.as_slice()).chain(cells);
            let row = entry.row(&Answered::of("Done", &review));
            let staged = self.store.stage_all(parts, |growth| {
                growth.rows("proposal", 1)?;
                growth.rows("dependency", p.cells.len() as u64)?;
                growth.long_row("chain", row)
            })?;
            objects = staged.map_err(Error::CatalogFull)?;
        }
        let result = self.control()?.update(&self.store.db, &entry, |tx| {
            check(tx, c, Right::WriteNew)?;
            check(tx, c, Right::Read)?;
            if reviewed(tx, &review, c)? {
                return Ok(review);
            }
            validate(tx, &review, c)?;
            if !fresh {
                return Err(Error::Conflict);
            }
            tx.execute(
                "INSERT INTO proposal VALUES(?,?,?,?,'Pending')",
                params![
                    p.id as i64,
                    review.binding,
                    c.grant.to_le_bytes(),
                    p.deadline.to_be_bytes()
                ],
            )?;
            for id in p.cells.keys() {
                tx.execute(
                    "INSERT INTO dependency VALUES(?,?)",
                    [p.id as i64, *id as i64],
                )?;
            }
            for &object in &objects {
                Store::retain(tx, object)?;
            }
            Ok(review)
        });
        self.take_back(&result, &objects);
        result
    }
    /// A full catalog keeps none of the bytes staged for the refused request. The
    /// chain already has its answer. What cannot be removed here is an orphan
    /// which the next collection takes.
    fn take_back<T>(&mut self, result: &Result<T>, staged: &[VerifiedObject]) {
        if matches!(result, Err(Error::CatalogFull(_))) {
            let _ = self.store.unstage(staged);
        }
    }
    pub fn decide(
        &mut self,
        c: Call,
        request: RequestId,
        review: &Review,
        action: Action,
    ) -> Result<DecisionReceipt> {
        self.ready()?;
        let right = if action == Action::Cancel {
            Right::Cancel
        } else {
            Right::Promote
        };
        check(&self.store.db, c, right)?;
        let req = request.raw().to_le_bytes();
        // The supplied binding names the proposal. The other one is made from
        // the content, so two refused contents are two bodies.
        let content = review.bind(self.scope, c);
        let entry = Entry::new(Operation::Decide, Some(c), &req)
            .with(review.binding)
            .with(content)
            .with(action.name());
        self.control()?.update(&self.store.db, &entry, |tx| {
            check(tx, c, Right::Read)?;
            check(tx, c, right)?;
            let action_name = action.name();
            let status = tx
                .query_row(
                    "SELECT status FROM proposal WHERE id=? AND binding=? AND grant_id=?",
                    params![review.id as i64, review.binding, c.grant.to_le_bytes()],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .ok_or(Error::NotFound)?;
            // The registered binding must be the one of this very content.
            if content != review.binding {
                return Err(Error::Conflict);
            }
            let mut receipt = DecisionReceipt {
                request,
                action,
                cells: BTreeMap::new(),
            };
            if let Some((binding, prior)) = tx
                .query_row(
                    "SELECT binding, action FROM decision WHERE request=?",
                    [req],
                    |r| Ok((r.get::<_, [u8; 32]>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()?
            {
                return if prior == action_name && binding == review.binding {
                    let mut stmt =
                        tx.prepare("SELECT generation,digest,cell FROM selection WHERE request=?")?;
                    receipt.cells = stmt
                        .query_map([req], |r| Ok((r.get::<_, i64>(2)? as u64, read_cell(r)?)))?
                        .collect::<rusqlite::Result<_>>()?;
                    Ok(receipt)
                } else {
                    Err(Error::Conflict)
                };
            }
            if status != "Pending" {
                return Err(Error::Conflict);
            }
            validate(tx, review, c)?;
            tx.execute(
                "UPDATE proposal SET status=? WHERE id=?",
                params![action_name, review.id as i64],
            )?;
            tx.execute(
                "INSERT INTO decision(request,binding,action,proposal) VALUES(?,?,?,?)",
                params![req, review.binding, action_name, review.id as i64],
            )?;
            tx.execute("INSERT INTO delivery VALUES(last_insert_rowid())", [])?;
            if action == Action::Accept {
                for (&id, (prior, object)) in &review.cells {
                    let generation = prior
                        .generation
                        .checked_add(1)
                        .filter(|n| i64::try_from(*n).is_ok())
                        .ok_or(Error::Conflict)?;
                    tx.execute(
                        "INSERT OR REPLACE INTO cell VALUES(?,?,?)",
                        params![id as i64, generation as i64, object.as_bytes()],
                    )?;
                    if tx.execute(
                        "INSERT INTO pin(domain, digest) SELECT domain, digest FROM object WHERE
            domain=? AND digest=?",
                        params![self.scope.domain.raw() as i64, object.as_bytes()],
                    )? != 1
                    {
                        return Err(Error::Conflict);
                    }
                    tx.execute(
                        "UPDATE proposal SET status='Cancelled' WHERE status='Pending' AND id IN
            (SELECT proposal FROM dependency WHERE cell=?)",
                        [id as i64],
                    )?;
                    tx.execute(
                        "INSERT INTO selection VALUES(?,?,?,?)",
                        params![req, id as i64, generation as i64, object.as_bytes()],
                    )?;
                    receipt.cells.insert(
                        id,
                        Cell {
                            generation,
                            object: Some(*object),
                        },
                    );
                }
            }
            Ok(receipt)
        })
    }
}

mod campaign;
impl Broker {
    fn write<T: Outcome>(
        &mut self,
        c: Call,
        right: Right,
        entry: &Entry,
        effect: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        self.ready()?;
        // Serialize issue with a cancellation even when authority is missing.
        let local = self.local_stops();
        if !local.is_empty() {
            return Err(Error::RecoveryOnly);
        }
        self.authorized_update(c, right, entry, effect)
    }
    fn authorized_update<T: Outcome>(
        &self,
        c: Call,
        right: Right,
        entry: &Entry,
        effect: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        check(&self.store.db, c, right)?;
        self.control()?.update(&self.store.db, entry, |db| {
            check(db, c, right)?;
            effect(db)
        })
    }
}
mod budget;
pub use budget::{Holds, Occupancy};
mod publication;
impl Broker {
    /// A dispatch decision is not transferable. Every effect checks again.
    pub fn authorize(&self, c: Call, intent: Right) -> Result<()> {
        self.ready()?;
        // No operation has this name, so the chain could not give it back.
        let operation = Operation::check_of(intent).ok_or(Error::NotFound)?;
        self.logged(c, operation, &fresh()?, &[], |db| check(db, c, intent))
    }
    /// End every review whose deadline has passed. A retry for the same time
    /// changes nothing. A decision checks the deadline again.
    pub fn expire_reviews(&mut self, now: u64) -> Result<()> {
        self.ready()?;
        let entry = Entry::new(Operation::ExpireReviews, None, &now.to_le_bytes());
        self.control()?.update(&self.store.db, &entry, |db| {
            if entry.receipt::<()>(db, "Done")?.is_some() {
                return Ok(());
            }
            db.execute(
                "UPDATE proposal SET status='Expired' WHERE status='Pending' AND deadline<=?",
                [now.to_be_bytes()],
            )?;
            Ok(())
        })
    }
    pub fn advance_evidence(&mut self, c: Call, next: u64) -> Result<()> {
        let entry = Entry::new(Operation::AdvanceEvidence, Some(c), &next.to_le_bytes());
        self.write(c, Right::Promote, &entry, |db| {
            if repeated::<()>(db, c, &entry, "Done")?.is_some() {
                return Ok(());
            }
            if db.execute(
                "UPDATE writer_scope SET evidence=?1 WHERE evidence<?1",
                [next as i64],
            )? != 1
            {
                return Err(Error::Conflict);
            }
            db.execute(
                "UPDATE proposal SET status='Cancelled' WHERE status='Pending'",
                [],
            )?;
            Ok(())
        })
    }
    /// A new policy ends every grant of the old one, also the caller's. A retry
    /// under it is refused like any other request of an ended grant.
    pub fn advance_policy(&mut self, c: Call, next: u64) -> Result<()> {
        let entry = Entry::new(Operation::AdvancePolicy, Some(c), &next.to_le_bytes());
        self.write(c, Right::PolicyAdmin, &entry, |db| {
            if db.execute(
                "UPDATE writer_scope SET policy=?1 WHERE policy<?1",
                [next as i64],
            )? != 1
            {
                return Err(Error::Conflict);
            }
            db.execute(
                "UPDATE proposal SET status='Cancelled' WHERE status='Pending'",
                [],
            )?;
            Ok(())
        })
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[test]
fn decision_needs_current_read() {
    use crate::authority::{Actor, Constraint, Factor, Policy};
    use mf_types::{Bytes, DomainId, ProjectId};
    let root = std::env::temp_dir().join(format!("decision-read-{}", std::process::id()));
    let dir = |name: &str| {
        let p = root.join(name);
        std::fs::create_dir_all(&p).unwrap();
        p
    };
    let mut b = Broker::create(
        &dir("catalog"),
        Scope {
            domain: DomainId::from_raw(1),
            project: ProjectId::from_raw(2),
            incarnation: 1,
        },
        Config::new(
            Some(30.),
            Bytes::new(4096),
            Bytes::new(1 << 18),
            Bytes::new(1 << 30),
            Bytes::new(1 << 20),
        )
        .unwrap(),
        Local {
            control: dir("control"),
            project: dir("project"),
            backup: dir("backup"),
            key: [42; 32],
            store_id: 1,
            generation: 1,
        },
    )
    .unwrap();
    let c = Call {
        actor: Actor {
            principal: 1,
            session: 1,
            audience: 1,
            purpose: 1,
            recipient: 1,
            attempt: 1,
        },
        grant: 1,
        now: 1,
    };
    b.grant(
        c,
        Permit {
            policy: Policy {
                factors: Factor::ALL
                    .into_iter()
                    .map(|f| {
                        (
                            f,
                            Constraint::Rights(
                                [Right::Read, Right::WriteNew, Right::Promote, Right::Execute]
                                    .into(),
                            ),
                        )
                    })
                    .collect(),
                extension: false,
                campaign: false,
                revision: 1,
            },
            parent: None,
            objects: None,
            expires: 100,
            quota: 4096,
        },
    )
    .unwrap();
    let p = Proposal {
        id: 1,
        policy: 1,
        evidence_epoch: 1,
        deadline: 50,
        cells: [(1, (Cell::default(), vec![42]))].into(),
        evidence: vec![1],
    };
    let r = b.review(c, &p).unwrap();
    // The binding of the kept proposal cannot carry another mapping, whichever
    // way the review was made.
    let mut changed = r.clone();
    changed.cells.get_mut(&1).unwrap().1 = r.evidence;
    let mut bytes = Vec::new();
    outcome::Outcome::write(&changed, &mut bytes);
    let forged: Review = Outcome::read(&mut bytes.as_slice()).unwrap();
    assert_eq!((forged.binding, &forged), (r.binding, &changed));
    for action in [Action::Accept, Action::Reject] {
        let refused = b.decide(c, RequestId::from_raw(2), &forged, action);
        assert_eq!(refused, Err(Error::Conflict));
    }
    // The chain tells two refused contents with one supplied binding apart.
    let last = |b: &Broker| -> (Vec<u8>, String) {
        let query = "SELECT body,outcome FROM chain ORDER BY seq DESC LIMIT 1";
        let row = b
            .store
            .db
            .query_row(query, [], |r| Ok((r.get(0)?, r.get(1)?)));
        row.unwrap()
    };
    let mut second = r.clone();
    second.deadline += 1;
    let bodies = [&forged, &second].map(|review| {
        let refused = b.decide(c, RequestId::from_raw(2), review, Action::Reject);
        assert_eq!(refused, Err(Error::Conflict));
        let (body, outcome) = last(&b);
        let actual = review.bind(b.scope, c);
        for part in [actual, r.binding] {
            assert!(body.windows(32).any(|held| held == part));
        }
        assert_eq!(outcome, "Aborted.Conflict");
        body
    });
    assert_ne!(bodies[0], bodies[1]);
    assert_eq!(b.cell(c, 1), Ok(Cell::default()));
    let accepted = b.decide(c, RequestId::from_raw(1), &r, Action::Accept);
    let head = accepted.unwrap().cells[&1];
    b.pin_campaign(c, 11, 1, head).unwrap();
    b.start_under(c, 11, 21).unwrap();
    // Isolate removal of just the read right after dispatch, keeping promotion.
    let entry = Entry::new(Operation::WithdrawRead, Some(c), &[1]);
    b.write(c, Right::WriteNew, &entry, |db| {
        db.execute(
            "UPDATE permission SET rights=rights & ~?",
            [1u32 << Right::Read as u32],
        )?;
        Ok(())
    })
    .unwrap();
    b.authorize(c, Right::Promote).unwrap();
    for id in [1, 3] {
        assert_eq!(
            b.decide(c, RequestId::from_raw(id), &r, Action::Accept),
            Err(Error::NotFound)
        );
        // The repeated decision reached the chain and gave nothing back.
        assert_eq!(last(&b).1, "Aborted.NotFound");
    }
    assert_eq!(b.review(c, &p), Err(Error::NotFound));
    assert_eq!(b.pin_campaign(c, 11, 1, head), Err(Error::NotFound));
    assert_eq!(b.start_under(c, 11, 21), Err(Error::NotFound));
    drop(b);
    std::fs::remove_dir_all(root).unwrap();
}
