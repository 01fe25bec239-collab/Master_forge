use super::*;
use crate::ledger::Key;
use budget::{assignment, holds, key_bytes, live_ledger};
use mf_wire::{Codec, Message, record::FactKind};

/// The receipt of this request, if it has one. The same request ID with another
/// run, epoch, attempt or result is a conflict.
fn receipt(db: &Connection, req: [u8; 16], run: u64, k: Key, id: ObjectId) -> Result<bool> {
    let kept = db
        .query_row(
            "SELECT p.run, p.epoch, p.digest, i.attempt FROM publication p JOIN issued i
            USING(run, epoch) WHERE request=?",
            [req],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, [u8; 8]>(1)?,
                    r.get::<_, [u8; 32]>(2)?,
                    r.get::<_, u32>(3)?,
                ))
            },
        )
        .optional()?;
    let asked = (
        run as i64,
        k.generation.to_be_bytes(),
        *id.as_bytes(),
        k.attempt,
    );
    match kept {
        None => Ok(false),
        Some(kept) if kept == asked => Ok(true),
        Some(_) => Err(Error::Conflict),
    }
}
fn owner(db: &Connection, c: Call, k: Key) -> Result<()> {
    let (_, stored, _, _, grant) = assignment(db, k.attempt, k.generation)?;
    if stored != k || grant != c.grant {
        return Err(Error::NotFound);
    }
    check(db, c, Right::Execute)
}
impl Broker {
    /// Record the current epoch before handing the attempt to the supervisor. A
    /// repeat returns the first receipt to a caller who may read today. It
    /// issues nothing, also when the attempt has ended since.
    pub fn submit(&mut self, c: Call, run: u64, k: Key) -> Result<()> {
        // One run has one submission in each epoch.
        let id = [run, k.generation].map(u64::to_le_bytes).concat();
        let entry = Entry::new(Operation::Submit, Some(c), &id).with(key_bytes(k));
        self.write(c, Right::Execute, &entry, |db| {
            owner(db, c, k)?;
            // The epoch and the attempt name exactly one key, which `owner` checked.
            let issued = db
                .query_row(
                    "SELECT attempt FROM issued WHERE run=? AND epoch=?",
                    params![run as i64, k.generation.to_be_bytes()],
                    |r| r.get::<_, u32>(0),
                )
                .optional()?;
            match issued {
                Some(attempt) if attempt == k.attempt => return check(db, c, Right::Read),
                Some(_) => return Err(Error::Conflict),
                None => (),
            }
            let ledger = live_ledger(db, c.now)?;
            let h = holds(db, &ledger, k)?;
            let (node, ..) = assignment(db, k.attempt, k.generation)?;
            if !ledger.can_issue(node, k) {
                return Err(Error::Conflict);
            }
            if h.stopped || h.quarantined || h.billed {
                return Err(Error::Conflict);
            }
            let changed = db.execute(
                "INSERT OR IGNORE INTO issued(run, epoch, attempt, generation)  SELECT ?1, ?2,
            ?3, ?4 WHERE NOT EXISTS(SELECT 1 FROM issued WHERE run=?1 AND (epoch>=?2 OR
            succeeded=1))",
                params![
                    run as i64,
                    k.generation.to_be_bytes(),
                    k.attempt,
                    k.generation as i64
                ],
            )?;
            if changed != 1 {
                return Err(Error::Conflict);
            }
            ledger.save(db)
        })
    }
    /// Synthetic validation supplies the sealed result bytes. A capture alone cannot publish.
    pub fn publish(
        &mut self,
        c: Call,
        run: u64,
        k: Key,
        request: RequestId,
        data: &[u8],
    ) -> Result<ObjectId> {
        self.ready()?;
        let db = &self.store.db;
        for right in [Right::Execute, Right::Read, Right::WriteNew, Right::Promote] {
            check(db, c, right)?;
        }
        let id = mf_types::ObjectType::BLOB.id_of(data);
        let req = request.raw().to_le_bytes();
        // Stage only the bytes of a new request. A repeat needs no room, and the
        // transaction below decides and records its answer.
        let new = owner(db, c, k).and_then(|()| receipt(db, req, run, k, id));
        let epoch = k.generation.to_be_bytes();
        let entry = Entry::new(Operation::Publish, Some(c), &req)
            .with(run.to_le_bytes())
            .with(key_bytes(k))
            .with(id.as_bytes());
        let staged = match new {
            Ok(false) => {
                let row = entry.row(&Answered::of("Done", &id));
                let parts = std::iter::once(data);
                let staged = self.store.stage_all(parts, |growth| {
                    growth.rows("issued", 1)?;
                    growth.rows("publication", 1)?;
                    // A saved ledger is written again as a whole.
                    for table in ["ledger_node", "ledger_op", "ledger_post", "ledger_amount"] {
                        growth.refilled(table)?;
                    }
                    growth.long_row("chain", row)
                });
                staged?.map_err(Error::CatalogFull)?.pop()
            }
            _ => None,
        };
        let result = self.write(c, Right::Promote, &entry, |db| {
            owner(db, c, k)?;
            check(db, c, Right::Read)?;
            check(db, c, Right::WriteNew)?;
            if receipt(db, req, run, k, id)? {
                return Ok(id);
            }
            let ledger = live_ledger(db, c.now)?;
            let h = holds(db, &ledger, k)?;
            if h.stopped || h.quarantined || !h.billed {
                return Err(Error::Conflict);
            }
            let bytes: Vec<u8> = db
                .query_row(
                    "SELECT body FROM supervisor_fact WHERE attempt=? AND epoch=? AND kind=?",
                    params![
                        k.attempt,
                        k.generation as i64,
                        FactKind::CaptureReady as i32
                    ],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or(Error::Conflict)?;
            let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, mf_wire::ALL)
                .map_err(|_| Error::Unavailable)?;
            let Message::Fact(f) = codec.decode(&bytes).map_err(|_| Error::RecoveryOnly)?.body
            else {
                return Err(Error::RecoveryOnly);
            };
            if f.object() != id.as_bytes() {
                return Err(Error::Conflict);
            }
            if db.execute(
                "UPDATE issued SET succeeded=1 WHERE run=?1 AND epoch=?2 AND attempt=?3 AND
            succeeded=0 AND epoch=(SELECT max(epoch) FROM issued WHERE run=?1)",
                params![run as i64, epoch, k.attempt],
            )? != 1
            {
                return Err(Error::Conflict);
            }
            Store::retain(db, staged.ok_or(Error::Conflict)?)?;
            ledger.save(db)?;
            db.execute(
                "INSERT INTO publication(request,run,epoch,digest) VALUES(?,?,?,?)",
                params![req, run as i64, epoch, id.as_bytes()],
            )?;
            Ok(id)
        });
        self.take_back(&result, staged.as_slice());
        result
    }
}
