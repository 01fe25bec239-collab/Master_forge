//! Sealed AIR segments within the broker-owned domain.
use super::*;
use crate::broker::{
    control::Entry,
    outcome::{Answered, Outcome},
};
use catalog::sql;
use commit::{finish, write};
use handles::add_pin;
use mf_types::segment::{SealRequest, SegmentError, SegmentHandle, SegmentStore};
use rusqlite::{OptionalExtension, params};
use std::io::Read;

type SegmentResult<T> = std::result::Result<T, SegmentError>;

fn unavailable(e: Diagnostic) -> SegmentError {
    SegmentError::Unavailable(e.to_string())
}

impl From<crate::broker::Error> for Diagnostic {
    fn from(_: crate::broker::Error) -> Self {
        error(43, "Unconfirmed segment. Recover the catalog before use.")
    }
}
/// Change the catalog as one request. Under a broker its position in the
/// control chain is reserved first.
fn publish<T: Outcome>(
    control: Option<&crate::broker::control::Control>,
    db: &rusqlite::Connection,
    entry: &Entry,
    effect: impl FnOnce(&rusqlite::Connection) -> Result<T>,
) -> Result<T> {
    if let Some(c) = control {
        return c.settle(db, entry, effect, |result| match result {
            Ok(value) => Answered::of("Done", value),
            Err(e) => Answered::of(&format!("Aborted.{}", e.code.get()), &()),
        });
    }
    let tx = db.unchecked_transaction().map_err(sql)?;
    let value = effect(&tx)?;
    finish(tx)?;
    Ok(value)
}
impl Store {
    fn active(&self, handle: &SegmentHandle) -> SegmentResult<()> {
        let state = self.db.query_row("SELECT s.released, p.owner IS NOT NULL FROM segment_request s
            LEFT JOIN pin p USING(domain,digest,owner) WHERE s.domain=? AND s.digest=? AND s.owner=?",
            params![self.domain(),handle.id().as_bytes(),handle.pin() as i64],
            |r| Ok((r.get::<_,bool>(0)?,r.get::<_,bool>(1)?))).optional().map_err(sql).map_err(unavailable)?;
        match state {
            Some((true, _)) => Err(SegmentError::Released),
            Some((false, true)) => Ok(()),
            _ => Err(SegmentError::UnknownHandle),
        }
    }
}

impl SegmentStore for Store {
    fn seal(&mut self, request: SealRequest<'_>) -> SegmentResult<SegmentHandle> {
        let key = request.request.raw().to_le_bytes();
        let domain = self.domain();
        let prior = self
            .db
            .query_row(
                "SELECT digest,owner,released FROM segment_request WHERE domain=? AND request=?",
                params![domain, key],
                |r| {
                    Ok((
                        ObjectId::from_bytes(r.get(0)?),
                        r.get::<_, i64>(1)? as u64,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(sql)
            .map_err(unavailable)?;
        if prior.is_some_and(|(_, _, released)| released) {
            return Err(SegmentError::Released);
        }
        let size = Bytes::new(request.bytes.len() as u64);
        let limit = self.config.segment_limit;
        if prior.is_none() && size > limit {
            return Err(SegmentError::TooLarge { limit, size });
        }
        let kind = ObjectType::AIR_SEGMENT;
        let actual = kind.id_of(request.bytes);
        if prior.is_some_and(|(id, _, _)| id != actual) {
            return Err(SegmentError::Conflict {
                request: request.request,
            });
        }
        if actual != request.expected {
            return Err(SegmentError::DigestMismatch {
                expected: request.expected,
                actual,
            });
        }
        if let Some((id, pin, _)) = prior {
            let handle = SegmentHandle::new(id, pin);
            SegmentStore::read(self, &handle)?;
            return Ok(handle);
        }
        let spec = ObjectSpec {
            kind,
            length: size,
            expected: actual,
        };
        // The root lock excludes any competing publication until cleanup ends.
        // A new request may add a pin, but it cannot repair previously
        // registered bytes. Check them before doing any staging or rename.
        let registered: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM object WHERE domain=? AND digest=?)",
                params![domain, actual.as_bytes()],
                |r| r.get(0),
            )
            .map_err(sql)
            .map_err(unavailable)?;
        if registered {
            self.files
                .verified(VerifiedObject {
                    domain: self.files.domain,
                    spec,
                })
                .map_err(|_| SegmentError::Damaged { id: actual })?;
        }
        let path = self.files.path(actual);
        let existed = path.try_exists().map_err(|e| unavailable(io_error(e)))?;
        let result = (|| -> Result<SegmentHandle> {
            let object = self.put(spec, request.bytes, limit)?;
            self.reap();
            let entry = Entry::new("seal segment", None, &key)
                .with(actual.as_bytes())
                .with(size.get().to_le_bytes());
            publish(self.control.as_ref(), &self.db, &entry, |tx| {
                let pin = add_pin(tx, object)?;
                write(
                    tx,
                    "segment_request",
                    "INSERT INTO segment_request VALUES(?,?,?,?,0)",
                    params![domain, key, actual.as_bytes(), pin.owner],
                )?;
                Ok(SegmentHandle::new(actual, pin.owner as u64))
            })
        })();
        // A failed commit may be ambiguous. Remove only an unregistered new
        // publication after the transaction has ended and rollback is observable.
        if result.is_err() && !existed && self.db.is_autocommit() {
            let registered: bool = self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM object WHERE domain=? AND digest=?)",
                    params![domain, actual.as_bytes()],
                    |row| row.get(0),
                )
                .map_err(sql)
                .map_err(unavailable)?;
            if !registered && path.try_exists().map_err(|e| unavailable(io_error(e)))? {
                self.files.used = None;
                std::fs::remove_file(&path).map_err(|e| unavailable(io_error(e)))?;
                files::sync_dir(path.parent().unwrap()).map_err(unavailable)?;
            }
        }
        result.map_err(|e| {
            if e.code == ErrorCode::of(Area::Store, 4) {
                SegmentError::Damaged { id: actual }
            } else {
                unavailable(e)
            }
        })
    }

    fn read(&self, handle: &SegmentHandle) -> SegmentResult<Vec<u8>> {
        self.active(handle)?;
        let id = handle.id();
        let size = self
            .db
            .query_row(
                "SELECT bytes FROM object WHERE domain=? AND digest=? AND kind='air-segment'",
                params![self.domain(), id.as_bytes()],
                |r| r.get::<_, i64>(0),
            )
            .map_err(sql)
            .map_err(unavailable)?;
        let length = Bytes::new(size as u64);
        let object = VerifiedObject {
            domain: self.files.domain,
            spec: ObjectSpec {
                kind: ObjectType::AIR_SEGMENT,
                length,
                expected: id,
            },
        };
        let mut bytes = Vec::new();
        self.files
            .verified(object)
            .map_err(|_| SegmentError::Damaged { id })?
            .read_to_end(&mut bytes)
            .map_err(|e| unavailable(io_error(e)))?;
        Ok(bytes)
    }

    fn release(&mut self, handle: SegmentHandle) -> SegmentResult<()> {
        self.active(&handle)?;
        self.reap();
        let domain = self.domain();
        let entry = Entry::new("release segment", None, &handle.pin().to_le_bytes())
            .with(handle.id().as_bytes());
        publish(self.control.as_ref(), &self.db, &entry, |tx| {
            write(
                tx,
                "release segment",
                "UPDATE segment_request SET released=1 WHERE domain=? AND owner=?",
                params![domain, handle.pin() as i64],
            )?;
            write(
                tx,
                "drop segment pin",
                "DELETE FROM pin WHERE domain=? AND owner=?",
                params![domain, handle.pin() as i64],
            )?;
            Ok(())
        })
        .map_err(unavailable)
    }
}
