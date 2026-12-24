//! Sealed AIR segments within the broker-owned domain.
use super::*;
use catalog::sql;
use commit::{finish, write};
use handles::add_pin;
use mf_types::segment::{SealRequest, SegmentError, SegmentHandle, SegmentStore};
use rusqlite::{Connection, OptionalExtension, params};
use std::io::Read;

type SegmentResult<T> = std::result::Result<T, SegmentError>;

fn unavailable(e: Diagnostic) -> SegmentError {
    SegmentError::Unavailable(e.to_string())
}

/// What a seal has ready before its transaction.
pub(crate) enum Staged {
    /// The catalog may have no room for the request. No byte is staged.
    Full,
    /// The request already has this handle.
    Known(SegmentHandle),
    /// Durable bytes without a pin. `existed` tells whether they were there before.
    Bytes {
        object: VerifiedObject,
        existed: bool,
    },
}
impl Store {
    pub(crate) fn active(&self, handle: &SegmentHandle) -> SegmentResult<()> {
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
    pub(crate) fn knows_segment(&self, request: RequestId) -> SegmentResult<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM segment_request WHERE domain=? AND request=?)",
                params![self.domain(), request.raw().to_le_bytes()],
                |r| r.get(0),
            )
            .map_err(sql)
            .map_err(unavailable)
    }
    fn registered(&self, id: ObjectId) -> Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM object WHERE domain=? AND digest=?)",
                params![self.domain(), id.as_bytes()],
                |r| r.get(0),
            )
            .map_err(sql)
    }
    /// Check a request and make its bytes durable. Nothing is pinned yet. `rest`
    /// counts the rows beside those of the segment and of its request.
    pub(crate) fn stage_segment(
        &mut self,
        request: &SealRequest<'_>,
        rest: impl FnOnce(&mut Growth<'_>) -> Result<()>,
    ) -> SegmentResult<Staged> {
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
            return Ok(Staged::Known(handle));
        }
        let spec = ObjectSpec {
            kind,
            length: size,
            expected: actual,
        };
        // The root lock excludes any competing publication until cleanup ends.
        // A new request may add a pin, but it cannot repair previously
        // registered bytes. Check them before doing any staging or rename.
        if self.registered(actual).map_err(unavailable)? {
            self.files
                .verified(VerifiedObject {
                    domain: self.files.domain,
                    spec,
                })
                .map_err(|_| SegmentError::Damaged { id: actual })?;
        }
        let path = self.files.path(actual);
        let existed = path.try_exists().map_err(|e| unavailable(io_error(e)))?;
        let room = self.admit(1, |growth| {
            growth.rows("segment_request", 1)?;
            rest(growth)
        });
        if let Err(e) = room {
            if e.code != catalog_full(Purpose::New).code {
                return Err(unavailable(e));
            }
            // A full catalog also keeps nothing of a killed seal.
            self.drop_object(actual).map_err(unavailable)?;
            return Ok(Staged::Full);
        }
        match self.put_bytes(spec, request.bytes, limit) {
            Ok(object) => {
                self.reap();
                Ok(Staged::Bytes { object, existed })
            }
            Err(e) => {
                if !existed {
                    self.drop_object(actual).map_err(unavailable)?;
                }
                Err(sealed(actual)(e))
            }
        }
    }
    /// Pin the staged bytes for one request inside the transaction of the caller.
    pub(crate) fn pin_segment(
        &self,
        tx: &Connection,
        request: RequestId,
        staged: &Staged,
    ) -> SegmentResult<SegmentHandle> {
        let object = match staged {
            Staged::Full => return Err(unavailable(catalog_full(Purpose::New))),
            Staged::Known(handle) => return self.active(handle).map(|()| *handle),
            Staged::Bytes { object, .. } => *object,
        };
        let id = object.id();
        let pin = add_pin(tx, object).map_err(sealed(id))?;
        write(
            tx,
            "segment_request",
            "INSERT INTO segment_request VALUES(?,?,?,?,0)",
            params![
                self.domain(),
                request.raw().to_le_bytes(),
                id.as_bytes(),
                pin.owner
            ],
        )
        .map_err(unavailable)?;
        Ok(SegmentHandle::new(id, pin.owner as u64))
    }
    /// Pin staged bytes in a transaction of the store alone.
    pub(super) fn seal_staged(
        &self,
        request: RequestId,
        staged: &Staged,
    ) -> SegmentResult<SegmentHandle> {
        let tx = self
            .db
            .unchecked_transaction()
            .map_err(|e| unavailable(sql(e)))?;
        let room = self.config.room;
        let before = room.begin(&tx).map_err(unavailable)?;
        let handle = self.pin_segment(&tx, request, staged)?;
        room.end(&tx, before).map_err(unavailable)?;
        finish(tx).map_err(unavailable)?;
        Ok(handle)
    }
    /// Take back the bytes which a seal without a pin brought.
    pub(crate) fn unstage_segment(&mut self, staged: &Staged) -> Result<()> {
        match staged {
            Staged::Bytes {
                object,
                existed: false,
            } => self.drop_object(object.id()),
            _ => Ok(()),
        }
    }
    // A failed commit may be ambiguous. Remove only an unregistered new
    // publication after the transaction has ended and rollback is observable.
    pub(super) fn drop_object(&mut self, id: ObjectId) -> Result<()> {
        if !self.db.is_autocommit() || self.registered(id)? {
            return Ok(());
        }
        let path = self.files.path(id);
        if path.try_exists().map_err(io_error)? {
            self.files.used = None;
            std::fs::remove_file(&path).map_err(io_error)?;
            files::sync_dir(path.parent().unwrap())?;
        }
        Ok(())
    }
    /// End the pin of one handle inside the transaction of the caller.
    pub(crate) fn unpin_segment(
        &self,
        tx: &Connection,
        handle: &SegmentHandle,
    ) -> SegmentResult<()> {
        self.active(handle)?;
        for (name, statement) in [
            (
                "release segment",
                "UPDATE segment_request SET released=1 WHERE domain=? AND owner=?",
            ),
            (
                "drop segment pin",
                "DELETE FROM pin WHERE domain=? AND owner=?",
            ),
        ] {
            write(
                tx,
                name,
                statement,
                params![self.domain(), handle.pin() as i64],
            )
            .map_err(unavailable)?;
        }
        Ok(())
    }
}
fn sealed(id: ObjectId) -> impl Fn(Diagnostic) -> SegmentError {
    move |e| {
        if e.code == ErrorCode::of(Area::Store, 4) {
            SegmentError::Damaged { id }
        } else {
            unavailable(e)
        }
    }
}

// The store alone. A broker runs the same steps inside its own transaction,
// which also records the request.
impl SegmentStore for Store {
    fn seal(&mut self, request: SealRequest<'_>) -> SegmentResult<SegmentHandle> {
        let staged = self.stage_segment(&request, |_| Ok(()))?;
        if let Staged::Known(handle) = staged {
            return Ok(handle);
        }
        let result = self.seal_staged(request.request, &staged);
        if result.is_err() {
            self.unstage_segment(&staged).map_err(unavailable)?;
        }
        result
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
        self.reap();
        let tx = self
            .db
            .unchecked_transaction()
            .map_err(|e| unavailable(sql(e)))?;
        self.unpin_segment(&tx, &handle)?;
        finish(tx).map_err(unavailable)
    }
}
