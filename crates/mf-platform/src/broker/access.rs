use super::*;
use crate::authority::access;
use mf_types::segment::{SealRequest, SegmentError, SegmentHandle, SegmentStore};
use std::ops::Range;
fn span_id(id: ObjectId, range: &Range<u64>) -> Vec<u8> {
    let mut out = id.as_bytes().to_vec();
    out.extend(range.start.to_le_bytes());
    out.extend(range.end.to_le_bytes());
    out
}
#[derive(Debug, PartialEq, Eq)]
pub struct Listing {
    pub generation: u64,
    pub entries: Vec<ObjectId>,
}
impl Broker {
    fn log(&self, c: Call, operation: &str, about: &[u8], allowed: bool) -> Result<()> {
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
        self.control()?.commit(
            tx,
            &Entry::new(operation, Some(c), about),
            if allowed { "Allowed" } else { "Refused" },
        )
    }
    pub(super) fn logged<T>(&self, c: Call, op: &str, about: &[u8], value: Result<T>) -> Result<T> {
        self.log(c, op, about, value.is_ok())?;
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
        self.logged(c, "list", &[], result)
    }
    pub fn cell(&self, c: Call, id: u64) -> Result<Cell> {
        self.ready()?;
        let result = (|| {
            check(&self.store.db, c, Right::Read)?;
            let cell = current(&self.store.db, id)?;
            check(&self.store.db, c, Right::Read)?;
            Ok(cell)
        })();
        self.logged(c, "cell", &id.to_le_bytes(), result)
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
            let tx = self.store.db.unchecked_transaction()?;
            access(&tx, c, Right::Read, Some((id, range.clone())), true)?;
            self.control()?.commit(
                tx,
                &Entry::new("disclose", Some(c), &span_id(id, &range)),
                "Allowed",
            )?;
            self.cache = Some((id, range.clone(), bytes.clone()));
            Ok(bytes)
        })();
        self.logged(
            c,
            if hit { "cache" } else { "read" },
            &span_id(id, &range),
            result,
        )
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
impl Segments {
    fn gate(&self, right: Right) -> SegmentResult<()> {
        self.broker
            .ready()
            .and_then(|_| check(&self.broker.store.db, self.caller, right))
            .map_err(|_| SegmentError::UnknownHandle)
    }
    fn finish<T>(&self, op: &str, about: &[u8], outcome: SegmentResult<T>) -> SegmentResult<T> {
        self.broker
            .log(self.caller, op, about, outcome.is_ok())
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
            .commit(
                tx,
                &Entry::new("disclose segment", Some(self.caller), &pin_id(handle)),
                "Allowed",
            )
            .map_err(|_| SegmentError::UnknownHandle)?;
        Ok(bytes)
    }
}
impl SegmentStore for Segments {
    fn seal(&mut self, request: SealRequest<'_>) -> SegmentResult<SegmentHandle> {
        let mut op = "seal";
        let mut about = request.request.raw().to_le_bytes().to_vec();
        about.extend(request.expected.as_bytes());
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
        self.finish(op, &about, outcome)
    }
    fn read(&self, handle: &SegmentHandle) -> SegmentResult<Vec<u8>> {
        self.finish("segment", &pin_id(handle), self.read_checked(handle))
    }
    fn release(&mut self, handle: SegmentHandle) -> SegmentResult<()> {
        let about = pin_id(&handle);
        let result = self
            .gate(Right::WriteNew)
            .and_then(|()| SegmentStore::release(&mut self.broker.store, handle));
        self.finish("release", &about, result)
    }
}
