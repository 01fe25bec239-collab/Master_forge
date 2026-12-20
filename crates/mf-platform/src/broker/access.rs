use super::*;
use crate::authority::access;
use mf_types::segment::{SealRequest, SegmentError, SegmentHandle, SegmentStore};
use std::ops::Range;
#[derive(Debug, PartialEq, Eq)]
pub struct Listing {
    pub generation: u64,
    pub entries: Vec<ObjectId>,
}
impl Broker {
    fn log(&self, c: Call, operation: &str, allowed: bool) -> Result<()> {
        self.ready()?;
        let tx = self.store.db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO access_log(actor, grant_id, at_ms, operation, allowed) VALUES(?,
            ?, ?, ?, ?)",
            params![
                c.actor.bytes(),
                c.grant.to_le_bytes(),
                c.now.to_be_bytes(),
                operation,
                allowed
            ],
        )?;
        self.store
            .control
            .as_ref()
            .ok_or(Error::RecoveryOnly)?
            .commit(tx, operation.as_bytes())
    }
    pub(super) fn logged<T>(&self, c: Call, op: &str, value: Result<T>) -> Result<T> {
        self.log(c, op, value.is_ok())?;
        value.map_err(|_| Error::NotFound)
    }
    pub fn list(&self, c: Call) -> Result<Listing> {
        self.ready()?;
        let db = &self.store.db;
        let result = (|| {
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
            check(db, c, Right::Read)?;
            Ok(Listing {
                generation,
                entries,
            })
        })();
        self.logged(c, "list", result)
    }
    pub fn cell(&self, c: Call, id: u64) -> Result<Cell> {
        self.ready()?;
        let result = (|| {
            check(&self.store.db, c, Right::Read)?;
            let cell = current(&self.store.db, id)?;
            check(&self.store.db, c, Right::Read)?;
            Ok(cell)
        })();
        self.logged(c, "cell", result)
    }
    /// Only independently verified bytes leave this process. No revocable file descriptors.
    pub fn read(&mut self, c: Call, id: ObjectId, range: Range<u64>) -> Result<Vec<u8>> {
        self.ready()?;
        let hit = self
            .cache
            .as_ref()
            .is_some_and(|(object, span, _)| *object == id && span == &range);
        let result = (|| {
            access(
                &self.store.db,
                c,
                Right::Read,
                Some((id, range.clone())),
                false,
            )?;
            if range.end - range.start > mf_wire::MAX_PART_BYTES as u64 {
                return Err(Error::NotFound);
            }
            let bytes = if let Some((_, _, data)) = self.cache.as_ref().filter(|_| hit) {
                data.clone()
            } else {
                self.store.excerpt(id, range.clone())?
            };
            let tx = self.store.db.transaction()?;
            access(&tx, c, Right::Read, Some((id, range.clone())), true)?;
            self.store
                .control
                .as_ref()
                .ok_or(Error::RecoveryOnly)?
                .commit(tx, id.as_bytes())?;
            self.cache = Some((id, range, bytes.clone()));
            Ok(bytes)
        })();
        self.logged(c, if hit { "cache" } else { "read" }, result)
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
type SegmentResult<T> = std::result::Result<T, SegmentError>;
impl Segments {
    fn gate(&self, right: Right, op: &str) -> SegmentResult<()> {
        self.broker
            .logged(
                self.caller,
                op,
                check(&self.broker.store.db, self.caller, right),
            )
            .map_err(|_| SegmentError::UnknownHandle)
    }
}
impl SegmentStore for Segments {
    fn seal(&mut self, request: SealRequest<'_>) -> SegmentResult<SegmentHandle> {
        self.gate(Right::WriteNew, "seal")?;
        self.gate(Right::Read, "seal replay")?;
        self.broker.store.seal(request)
    }
    fn read(&self, handle: &SegmentHandle) -> SegmentResult<Vec<u8>> {
        self.gate(Right::Read, "segment")?;
        let bytes = SegmentStore::read(&self.broker.store, handle)?;
        let tx = self
            .broker
            .store
            .db
            .unchecked_transaction()
            .map_err(|_| SegmentError::UnknownHandle)?;
        access(
            &tx,
            self.caller,
            Right::Read,
            Some((handle.id(), 0..bytes.len() as u64)),
            true,
        )
        .map_err(|_| SegmentError::UnknownHandle)?;
        self.broker
            .store
            .control
            .as_ref()
            .ok_or(SegmentError::UnknownHandle)?
            .commit(tx, handle.id().as_bytes())
            .map_err(|_| SegmentError::UnknownHandle)?;
        Ok(bytes)
    }
    fn release(&mut self, handle: SegmentHandle) -> SegmentResult<()> {
        self.gate(Right::WriteNew, "release")?;
        SegmentStore::release(&mut self.broker.store, handle)
    }
}
