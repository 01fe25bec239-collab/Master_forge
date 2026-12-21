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
    fn gate(&self, right: Right) -> SegmentResult<()> {
        self.broker
            .ready()
            .and_then(|_| check(&self.broker.store.db, self.caller, right))
            .map_err(|_| SegmentError::UnknownHandle)
    }
    fn finish<T>(&self, op: &str, outcome: SegmentResult<T>) -> SegmentResult<T> {
        self.broker
            .log(self.caller, op, outcome.is_ok())
            .map_err(|_| SegmentError::UnknownHandle)?;
        outcome
    }
    fn read_checked(&self, handle: &SegmentHandle) -> SegmentResult<Vec<u8>> {
        self.gate(Right::Read)?;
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
}
impl SegmentStore for Segments {
    fn seal(&mut self, request: SealRequest<'_>) -> SegmentResult<SegmentHandle> {
        let mut op = "seal";
        let outcome = (|| {
            self.gate(Right::WriteNew)?;
            self.gate(Right::Read)?;
            if self
                .broker
                .store
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM segment_request WHERE domain=? AND request=?)",
                    params![
                        self.broker.scope.domain.raw() as i64,
                        request.request.raw().to_le_bytes()
                    ],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(|_| SegmentError::UnknownHandle)?
            {
                op = "seal replay";
            }
            self.broker.store.seal(request)
        })();
        self.finish(op, outcome)
    }
    fn read(&self, handle: &SegmentHandle) -> SegmentResult<Vec<u8>> {
        self.finish("segment", self.read_checked(handle))
    }
    fn release(&mut self, handle: SegmentHandle) -> SegmentResult<()> {
        let result = self
            .gate(Right::WriteNew)
            .and_then(|()| SegmentStore::release(&mut self.broker.store, handle));
        self.finish("release", result)
    }
}
