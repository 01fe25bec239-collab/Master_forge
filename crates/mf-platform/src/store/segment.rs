//! JOIN: the sealed AIR segment contract, scoped to the store's fixed grant.
use super::*;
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
        let size = Bytes::new(request.bytes.len() as u64);
        let limit = self.config.segment_limit;
        if size > limit {
            return Err(SegmentError::TooLarge { limit, size });
        }
        let kind = ObjectType::AIR_SEGMENT;
        let actual = kind.id_of(request.bytes);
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
        if let Some((id, pin, released)) = prior {
            let handle = SegmentHandle::new(id, pin);
            if !released {
                SegmentStore::read(self, &handle)?;
            }
            return Ok(handle);
        }
        let spec = ObjectSpec {
            kind,
            length: size,
            expected: actual,
        };
        let object = self.put(spec, request.bytes, limit).map_err(unavailable)?;
        self.reap();
        let tx = self.db.transaction().map_err(sql).map_err(unavailable)?;
        let pin = add_pin(&tx, object).map_err(unavailable)?;
        write(
            &tx,
            "segment_request",
            "INSERT INTO segment_request VALUES(?,?,?,?,0)",
            params![domain, key, actual.as_bytes(), pin.owner],
        )
        .map_err(unavailable)?;
        finish(tx).map_err(unavailable)?;
        Ok(SegmentHandle::new(actual, pin.owner as u64))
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
        if length > self.config.segment_limit {
            return Err(SegmentError::TooLarge {
                limit: self.config.segment_limit,
                size: length,
            });
        }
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
        let tx = self.db.transaction().map_err(sql).map_err(unavailable)?;
        write(
            &tx,
            "release segment",
            "UPDATE segment_request SET released=1 WHERE domain=? AND owner=?",
            params![domain, handle.pin() as i64],
        )
        .map_err(unavailable)?;
        write(
            &tx,
            "drop segment pin",
            "DELETE FROM pin WHERE domain=? AND owner=?",
            params![domain, handle.pin() as i64],
        )
        .map_err(unavailable)?;
        finish(tx).map_err(unavailable)
    }
}
