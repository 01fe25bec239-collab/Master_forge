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
    fn log(&self, c: Call, operation: &str, entry: &Entry, answered: Answered) -> Result<()> {
        self.available()?;
        let allowed = answered.outcome == "Allowed";
        let effect = |db: &Connection| {
            db.execute(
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
            Ok(())
        };
        // An access whose log row failed is an abort and never `Allowed`.
        self.control()?
            .settle(&self.store.db, entry, effect, |logged| match logged {
                Ok(()) => answered,
                Err(_) => Answered::update(logged),
            })
    }
    pub(super) fn logged<T: Outcome>(
        &self,
        c: Call,
        op: &str,
        id: &[u8],
        about: &[u8],
        value: Result<T>,
    ) -> Result<T> {
        let entry = Entry::new(op, Some(c), id).with(about);
        self.log(c, op, &entry, Answered::access(&value))?;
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
        self.logged(c, "list", &fresh()?, &[], result)
    }
    pub fn cell(&self, c: Call, id: u64) -> Result<Cell> {
        self.ready()?;
        let result = (|| {
            check(&self.store.db, c, Right::Read)?;
            let cell = current(&self.store.db, id)?;
            check(&self.store.db, c, Right::Read)?;
            Ok(cell)
        })();
        self.logged(c, "cell", &fresh()?, &id.to_le_bytes(), result)
    }
    /// Only independently verified bytes leave this process. No revocable file descriptors.
    pub fn read(&mut self, c: Call, id: ObjectId, range: Range<u64>) -> Result<Vec<u8>> {
        self.ready()?;
        let request = fresh()?;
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
            let entry = Entry::new("disclose", Some(c), &request).with(span_id(id, &range));
            self.control()?.update(&self.store.db, &entry, |db| {
                access(db, c, Right::Read, Some((id, range.clone())), true)
            })?;
            self.cache = Some((id, range.clone(), bytes.clone()));
            Ok(bytes)
        })();
        // The chain names the disclosed bytes and never holds them.
        let shown = result.as_ref().map(|bytes| disclosed(bytes));
        self.logged(
            c,
            if hit { "cache" } else { "read" },
            &request,
            &span_id(id, &range),
            shown.map_err(|&e| e),
        )?;
        result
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
    fn finish<T: Outcome>(
        &self,
        op: &str,
        entry: &Entry,
        outcome: &SegmentResult<T>,
    ) -> SegmentResult<()> {
        self.broker
            .log(self.caller, op, entry, Answered::segment(outcome))
            .map_err(|_| SegmentError::UnknownHandle)
    }
    fn read_checked(&self, request: &[u8], handle: &SegmentHandle) -> SegmentResult<Vec<u8>> {
        self.gate(Right::Read)?;
        let bytes = SegmentStore::read(&self.broker.store, handle)?;
        let entry = Entry::new("disclose segment", Some(self.caller), request).with(pin_id(handle));
        let span = (handle.id(), 0..bytes.len() as u64);
        let consume = |db: &Connection| access(db, self.caller, Right::Read, Some(span), true);
        self.broker
            .control()
            .and_then(|control| control.update(&self.broker.store.db, &entry, consume))
            .map_err(|_| SegmentError::UnknownHandle)?;
        Ok(bytes)
    }
}
impl SegmentStore for Segments {
    fn seal(&mut self, request: SealRequest<'_>) -> SegmentResult<SegmentHandle> {
        let mut op = "seal";
        // Bind the bytes that came in, whether or not they are kept.
        let (key, size) = (request.request.raw(), request.bytes.len() as u64);
        let submitted = mf_types::ObjectType::AIR_SEGMENT.id_of(request.bytes);
        let expected = request.expected;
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
        let entry = Entry::new(op, Some(self.caller), &key.to_le_bytes())
            .with(expected.as_bytes())
            .with(submitted.as_bytes())
            .with(size.to_le_bytes());
        self.finish(op, &entry, &outcome)?;
        outcome
    }
    fn read(&self, handle: &SegmentHandle) -> SegmentResult<Vec<u8>> {
        let request = fresh().map_err(|_| SegmentError::UnknownHandle)?;
        let outcome = self.read_checked(&request, handle);
        let entry = Entry::new("segment", Some(self.caller), &request).with(pin_id(handle));
        let shown = outcome.as_ref().map(|bytes| disclosed(bytes));
        self.finish("segment", &entry, &shown.map_err(Clone::clone))?;
        outcome
    }
    fn release(&mut self, handle: SegmentHandle) -> SegmentResult<()> {
        let entry = Entry::new("release", Some(self.caller), &pin_id(&handle));
        let result = self
            .gate(Right::WriteNew)
            .and_then(|()| SegmentStore::release(&mut self.broker.store, handle));
        self.finish("release", &entry, &result)?;
        result
    }
}
