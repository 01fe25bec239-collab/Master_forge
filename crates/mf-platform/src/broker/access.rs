use super::*;
use crate::{authority::access, store::Staged};
use mf_types::segment::{SealRequest, SegmentError, SegmentHandle, SegmentStore};
use std::ops::Range;
fn span_id(id: ObjectId, range: &Range<u64>) -> Vec<u8> {
    let mut out = id.as_bytes().to_vec();
    out.extend(range.start.to_le_bytes());
    out.extend(range.end.to_le_bytes());
    out
}
/// A fresh ID for one access.
pub(super) fn fresh() -> Result<Vec<u8>> {
    Ok(crate::store::upload_uuid()?.into_bytes())
}
/// The ID and length of the bytes that left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disclosed {
    pub object: ObjectId,
    pub length: u64,
}
fn disclosed(bytes: &[u8]) -> Disclosed {
    Disclosed {
        object: mf_types::ObjectType::BLOB.id_of(bytes),
        length: bytes.len() as u64,
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub generation: u64,
    pub entries: Vec<ObjectId>,
}
impl Broker {
    /// Run one access. Its effect, its row in the access log and its answer enter
    /// the catalog in one transaction, after the reservation. A refused access
    /// has no effect and keeps its row.
    fn access<T, E>(
        &self,
        c: Call,
        op: Operation,
        entry: &Entry,
        effect: impl FnOnce(&Connection) -> std::result::Result<T, E>,
        record: impl Fn(&std::result::Result<T, E>) -> Answered,
    ) -> Result<std::result::Result<T, E>> {
        let run = |db: &Connection| {
            db.execute_batch("SAVEPOINT access")?;
            let result = effect(db);
            if result.is_err() {
                db.execute_batch("ROLLBACK TO access")?;
            }
            db.execute_batch("RELEASE access")?;
            db.execute(
                "INSERT INTO access_log(actor, grant_id, at_ms, operation, allowed) VALUES(?,
            ?, ?, ?, ?)",
                params![
                    c.actor.bytes(),
                    c.grant.to_le_bytes(),
                    c.now.to_be_bytes(),
                    op.name(),
                    result.is_ok()
                ],
            )?;
            Ok(result)
        };
        // An access whose log row failed is an abort and never `Allowed`.
        self.control()?
            .settle(&self.store.db, entry, run, |logged| match logged {
                Ok(result) => record(result),
                Err(e) => Answered::update::<()>(&Err(*e), op),
            })
    }
    /// An access of the broker. A caller learns only that there is nothing to see.
    pub(super) fn logged<T: Outcome>(
        &self,
        c: Call,
        op: Operation,
        id: &[u8],
        about: &[u8],
        effect: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let entry = Entry::new(op, Some(c), id).with(about);
        self.access(c, op, &entry, effect, Answered::access)?
            .map_err(|_| Error::NotFound)
    }
    pub fn list(&self, c: Call) -> Result<Listing> {
        self.ready()?;
        self.logged(c, Operation::List, &fresh()?, &[], |db| {
            check(db, c, Right::Read)?;
            let generation = db.query_row(
                "SELECT coalesce(max(seq),0) FROM decision WHERE action='Accepted'",
                [],
                |r| r.get::<_, i64>(0),
            )? as u64;
            let entries = db
                .prepare("SELECT DISTINCT digest FROM cell ORDER BY digest")?
                .query_map([], |r| r.get(0).map(ObjectId::from_bytes))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(Listing {
                generation,
                entries,
            })
        })
    }
    pub fn cell(&self, c: Call, id: u64) -> Result<Cell> {
        self.ready()?;
        self.logged(c, Operation::Cell, &fresh()?, &id.to_le_bytes(), |db| {
            check(db, c, Right::Read)?;
            current(db, id)
        })
    }
    /// Only independently verified bytes leave this process. No revocable file descriptors.
    pub fn read(&mut self, c: Call, id: ObjectId, range: Range<u64>) -> Result<Vec<u8>> {
        self.ready()?;
        let db = &self.store.db;
        let span = || Some((id, range.clone()));
        let kept = self.cache.as_ref();
        let hit = kept.filter(|(object, span, _)| *object == id && span == &range);
        // Read and verify the bytes before the transaction. It checks the right
        // again and uses the allowance.
        let bytes = access(db, c, Right::Read, span(), false).and_then(|()| {
            if range.end - range.start > mf_wire::MAX_PART_BYTES as u64 {
                return Err(Error::NotFound);
            }
            match hit {
                Some((_, _, data)) => Ok(data.clone()),
                None => Ok(self.store.excerpt(id, range.clone())?),
            }
        });
        let op = if hit.is_some() {
            Operation::Cache
        } else {
            Operation::Read
        };
        // The chain names the disclosed bytes and never holds them.
        self.logged(c, op, &fresh()?, &span_id(id, &range), |db| {
            let bytes = bytes.as_ref().map_err(|&e| e)?;
            access(db, c, Right::Read, span(), true)?;
            Ok(disclosed(bytes))
        })?;
        let bytes = bytes?;
        self.cache = Some((id, range, bytes.clone()));
        Ok(bytes)
    }
    pub fn segments(self, caller: Call) -> Segments {
        Segments {
            broker: self,
            caller,
        }
    }
}
pub struct Segments {
    broker: Broker,
    caller: Call,
}
fn pin_id(handle: &SegmentHandle) -> Vec<u8> {
    let mut out = handle.id().as_bytes().to_vec();
    out.extend(handle.pin().to_le_bytes());
    out
}
type SegmentResult<T> = std::result::Result<T, SegmentError>;
fn hidden(_: Error) -> SegmentError {
    SegmentError::UnknownHandle
}
impl Segments {
    fn allowed(&self, db: &Connection, rights: &[Right]) -> SegmentResult<()> {
        rights
            .iter()
            .try_for_each(|&right| check(db, self.caller, right))
            .map_err(hidden)
    }
    fn gate(&self, rights: &[Right]) -> SegmentResult<()> {
        self.broker.ready().map_err(hidden)?;
        self.allowed(&self.broker.store.db, rights)
    }
    /// Run one segment call as one access.
    fn finish<T: Outcome>(
        &self,
        op: Operation,
        entry: &Entry,
        effect: impl FnOnce(&Connection) -> SegmentResult<T>,
    ) -> SegmentResult<T> {
        self.broker.available().map_err(hidden)?;
        self.broker
            .access(self.caller, op, entry, effect, Answered::segment)
            .map_err(|e| match e {
                Error::CatalogFull(_) => SegmentError::Unavailable(e.to_string()),
                e => hidden(e),
            })?
    }
}
impl SegmentStore for Segments {
    fn seal(&mut self, request: SealRequest<'_>) -> SegmentResult<SegmentHandle> {
        const RIGHTS: [Right; 2] = [Right::WriteNew, Right::Read];
        let mut op = Operation::Seal;
        // Bind the bytes that came in, whether or not they are kept.
        let submitted = mf_types::ObjectType::AIR_SEGMENT.id_of(request.bytes);
        let entry = |op| {
            Entry::new(op, Some(self.caller), &request.request.raw().to_le_bytes())
                .with(request.expected.as_bytes())
                .with(submitted.as_bytes())
                .with((request.bytes.len() as u64).to_le_bytes())
        };
        // The answer is one handle.
        let row = entry(op).row(&Answered {
            outcome: String::new(),
            result: vec![0; 64],
        });
        // Stage outside the transaction. It pins the bytes, and records the
        // request, the access and the handle beside that pin.
        let staged = self.gate(&RIGHTS).and_then(|()| {
            let store = &mut self.broker.store;
            if store.knows_segment(request.request)? {
                op = Operation::SealReplay;
            }
            store.stage_segment(&request, |growth| {
                growth.rows("access_log", 1)?;
                growth.long_row("chain", row)
            })
        });
        // Nothing is staged, and so nothing is reserved either.
        if let Ok(Staged::Full(full)) = staged {
            let full = Error::CatalogFull(full);
            return Err(SegmentError::Unavailable(full.to_string()));
        }
        let entry = entry(op);
        let outcome = self.finish(op, &entry, |db| {
            let staged = staged.as_ref().map_err(Clone::clone)?;
            self.allowed(db, &RIGHTS)?;
            self.broker.store.pin_segment(db, request.request, staged)
        });
        if outcome.is_err()
            && let Ok(Staged::Bytes { object, .. }) = &staged
        {
            // Also take back what a killed seal left. The chain already keeps the
            // answer. What stays here is an orphan which the next collection takes.
            let _ = self.broker.store.unstage(&[*object]);
        }
        outcome
    }
    fn read(&self, handle: &SegmentHandle) -> SegmentResult<Vec<u8>> {
        let store = &self.broker.store;
        let bytes = self
            .gate(&[Right::Read])
            .and_then(|()| SegmentStore::read(store, handle));
        let request = fresh().map_err(hidden)?;
        let entry =
            Entry::new(Operation::Segment, Some(self.caller), &request).with(pin_id(handle));
        self.finish(Operation::Segment, &entry, |db| {
            let bytes = bytes.as_ref().map_err(Clone::clone)?;
            store.active(handle)?;
            let span = (handle.id(), 0..bytes.len() as u64);
            access(db, self.caller, Right::Read, Some(span), true).map_err(hidden)?;
            Ok(disclosed(bytes))
        })?;
        bytes
    }
    fn release(&mut self, handle: SegmentHandle) -> SegmentResult<()> {
        let gate = self
            .gate(&[Right::WriteNew])
            .and_then(|()| self.broker.store.active(&handle));
        self.broker.store.reap();
        let op = match gate {
            Ok(()) => Operation::Release,
            Err(_) => Operation::RefusedRelease,
        };
        let entry = Entry::new(op, Some(self.caller), &pin_id(&handle));
        let outcome = self.finish(op, &entry, |db| {
            gate.clone()?;
            self.allowed(db, &[Right::WriteNew])?;
            self.broker.store.unpin_segment(db, &handle)
        });
        // A release that ends nothing gets no row from the closing space. Its
        // caller still learns why it was refused.
        match (outcome, gate) {
            (Err(SegmentError::Unavailable(_)), Err(why)) => Err(why),
            (outcome, _) => outcome,
        }
    }
}
