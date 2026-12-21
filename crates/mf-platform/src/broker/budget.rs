use super::*;
use crate::ledger::{Amounts, Answer, Key, Ledger, Posting, Request, State};
use mf_wire::{
    Codec, Frame, Message,
    record::{Certainty, Fact, FactKind, Meter},
};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Occupancy {
    pub cpu: u64,
    pub plain: u64,
    pub shared: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Holds {
    pub occupancy: Occupancy,
    pub money: u128,
    pub quarantined: bool,
    pub stopped: bool,
    pub billed: bool,
}
pub(super) fn assignment(
    db: &Connection,
    attempt: u32,
    epoch: u64,
) -> Result<(u64, Key, Occupancy, bool, u128)> {
    db.query_row(
        "SELECT node, lease, operation, cpu, plain, shared, quarantined, grant_id FROM
            assignment WHERE attempt=? AND epoch=?",
        params![attempt, epoch as i64],
        |r| {
            let value = |i| r.get::<_, i64>(i).map(|v| v as u64);
            Ok((
                value(0)?,
                Key {
                    lease: value(1)?,
                    generation: epoch,
                    operation: value(2)?,
                    attempt,
                },
                Occupancy {
                    cpu: value(3)?,
                    plain: value(4)?,
                    shared: value(5)?,
                },
                r.get(6)?,
                u128::from_le_bytes(r.get(7)?),
            ))
        },
    )
    .optional()?
    .ok_or(Error::NotFound)
}
pub(super) fn live_ledger(db: &Connection, now: u64) -> Result<Ledger> {
    let mut ledger = fenced_ledger(db, now)?;
    ledger.advance(now);
    Ok(ledger)
}
fn fenced_ledger(db: &Connection, now: u64) -> Result<Ledger> {
    let mut ledger = Ledger::load(db)?;
    fence_issuers(db, &mut ledger, now)?;
    Ok(ledger)
}
fn fence_issuers(db: &Connection, ledger: &mut Ledger, now: u64) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT node, lease, epoch, operation, attempt FROM assignment a JOIN
            permission p ON p.id=a.grant_id WHERE p.revoked OR p.expiry<=? OR
            p.revision!=(SELECT policy FROM writer_scope)",
    )?;
    let mut rows = stmt.query([now.to_be_bytes()])?;
    while let Some(r) = rows.next()? {
        ledger.fence(
            r.get::<_, i64>(0)? as u64,
            Key {
                lease: r.get::<_, i64>(1)? as u64,
                generation: r.get::<_, i64>(2)? as u64,
                operation: r.get::<_, i64>(3)? as u64,
                attempt: r.get(4)?,
            },
        );
    }
    Ok(())
}
pub(super) fn has(db: &Connection, k: Key, kind: FactKind) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM supervisor_fact WHERE attempt=? AND epoch=? AND
            kind=?)",
        params![k.attempt, k.generation as i64, kind as i32],
        |r| r.get(0),
    )?)
}
pub(super) fn holds(db: &Connection, l: &Ledger, k: Key) -> Result<Holds> {
    let (n, found, mut occupancy, quarantined, _) = assignment(db, k.attempt, k.generation)?;
    if found != k {
        return Err(Error::NotFound);
    }
    let status = l
        .state(n)
        .and_then(|s| s.ops.get(&k))
        .ok_or(Error::NotFound)?;
    if matches!(status, Answer::Refused | Answer::Stopped) && has(db, k, FactKind::StopAsked)? {
        return Ok(Holds {
            occupancy: Occupancy::default(),
            money: 0,
            stopped: true,
            billed: false,
            quarantined,
        });
    }
    if !matches!(
        status,
        Answer::Admitted | Answer::Released | Answer::CancelRequested
    ) {
        return Err(Error::Conflict);
    }
    let quarantined = quarantined || l.disputed(n, k);
    let stopped =
        l.stopped(n) || has(db, k, FactKind::StopAsked)? || *status == Answer::CancelRequested;
    if !quarantined {
        if has(db, k, FactKind::TreeGone)? {
            occupancy.cpu = 0;
            occupancy.plain = 0;
        }
        if has(db, k, FactKind::DeviceQuiet)? {
            occupancy.shared = 0;
        }
    }
    Ok(Holds {
        occupancy,
        money: l.remaining(n, k, Meter::Money),
        quarantined,
        stopped,
        billed: !quarantined && *status == Answer::Released,
    })
}
impl Broker {
    // Import only after the original prefix and pins verify. Keep the
    // independent delivery pending across every cut, including after commit.
    pub(super) fn install_stops(&mut self) -> Result<()> {
        let mut ledger = Ledger::load(&self.store.db)?;
        let mut changed = false;
        for &node in &self.recovery_stops {
            if !ledger.state(node).is_some_and(|s| s.stopped) {
                if ledger.stop(node) != Answer::Stopped {
                    return Err(Error::RecoveryOnly);
                }
                changed = true;
            }
        }
        if changed {
            let tx = self.store.db.transaction()?;
            ledger.save(&tx)?;
            self.store
                .control
                .as_ref()
                .ok_or(Error::RecoveryOnly)?
                .commit(tx, b"stop")?;
        }
        self.finish_deliveries()
    }
    fn finish_deliveries(&mut self) -> Result<()> {
        let db = &self.store.db;
        let ledger = Ledger::load(db)?;
        let mut pending = self.recovery_stops.clone();
        for &node in &self.recovery_stops {
            let mut confirmed = true;
            for k in ledger.stop_targets(node) {
                if !db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM supervisor_fact WHERE attempt=? AND epoch=?
                     AND kind=? AND confirmed)",
                    params![k.attempt, k.generation as i64, FactKind::StopAsked as i32],
                    |r| r.get::<_, bool>(0),
                )? {
                    confirmed = false;
                    break;
                }
            }
            if confirmed {
                pending.remove(&node);
            }
        }
        if pending != self.recovery_stops {
            self.store
                .control
                .as_ref()
                .ok_or(Error::RecoveryOnly)?
                .save_stops(&pending)?;
            self.recovery_stops = pending;
        }
        Ok(())
    }
    pub fn stop(&mut self, c: Call, node: u64) -> Result<Answer> {
        if self.ready() == Err(Error::RecoveryOnly) {
            // No catalog mutation, refund or new authority from a held scope.
            check(&self.store.db, c, Right::Cancel)?;
            if Ledger::load(&self.store.db)?.stop(node) != Answer::Stopped {
                return Ok(Answer::Refused);
            }
            let mut pending = self.recovery_stops.clone();
            pending.insert(node);
            self.store
                .control
                .as_ref()
                .ok_or(Error::RecoveryOnly)?
                .save_stops(&pending)?;
            self.recovery_stops = pending;
            return Ok(Answer::Stopped);
        }
        self.write(c, Right::Cancel, b"stop", |db| {
            let mut ledger = Ledger::load(db)?;
            let result = ledger.stop(node);
            if result != Answer::Stopped {
                return Ok(result);
            }
            fence_issuers(db, &mut ledger, c.now)?;
            ledger.advance(c.now);
            ledger.save(db)?;
            Ok(result)
        })
    }
    pub fn fund(&mut self, c: Call, limit: Amounts) -> Result<()> {
        self.write(c, Right::Execute, b"fund", |db| {
            if db.query_row("SELECT EXISTS(SELECT 1 FROM ledger_node)", [], |r| {
                r.get::<_, bool>(0)
            })? || !limit.contains_key(&Meter::Fuel)
            {
                return Err(Error::Conflict);
            }
            Ledger::new(0, limit).map_err(|_| Error::Conflict)?.save(db)
        })
    }
    pub fn delegate(&mut self, c: Call, parent: u64, n: u64, limit: Amounts) -> Result<Answer> {
        self.write(c, Right::Execute, b"delegate", |db| {
            let mut l = live_ledger(db, c.now)?;
            let answer = l.open(parent, n, limit);
            l.save(db)?;
            Ok(answer)
        })
    }
    pub fn reserve(
        &mut self,
        c: Call,
        node: u64,
        request: Request,
        hold: Occupancy,
    ) -> Result<Answer> {
        let k = request.key;
        self.write(c, Right::Execute, b"reserve", |db| {
            let mut l = live_ledger(db, c.now)?;
            let fresh = db.execute(
                "INSERT OR IGNORE INTO assignment(attempt, epoch, node, lease, operation,
            grant_id, cpu, plain, shared) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    k.attempt,
                    k.generation as i64,
                    node as i64,
                    k.lease as i64,
                    k.operation as i64,
                    c.grant.to_le_bytes(),
                    hold.cpu as i64,
                    hold.plain as i64,
                    hold.shared as i64
                ],
            )? == 1;
            if !fresh
                && db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM assignment WHERE lease=? AND operation=?
                 AND attempt=? AND epoch<>? AND grant_id=?)",
                    params![
                        k.lease as i64,
                        k.operation as i64,
                        k.attempt,
                        k.generation as i64,
                        c.grant.to_le_bytes()
                    ],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Ok(Answer::OpConflict);
            }
            let (n, found, prior, _, owner) = assignment(db, k.attempt, k.generation)?;
            if owner != c.grant {
                return Err(Error::NotFound);
            }
            if (node, k, hold) != (n, found, prior) {
                return Ok(Answer::OpConflict);
            }
            let answer = l.admit_op(node, request);
            if !l.state(node).is_some_and(|s| s.ops.contains_key(&k)) {
                if fresh && answer == Answer::Invalid {
                    db.execute(
                        "DELETE FROM assignment WHERE attempt=? AND epoch=?",
                        params![k.attempt, k.generation as i64],
                    )?;
                    return Ok(answer);
                }
                return Err(Error::Conflict);
            }
            l.save(db)?;
            Ok(if !fresh && answer == Answer::Admitted {
                Answer::Replay
            } else {
                answer
            })
        })
    }
    pub fn settle(&mut self, c: Call, k: Key, p: Posting) -> Result<Answer> {
        self.write(c, Right::Execute, b"settle", |db| {
            let mut l = live_ledger(db, c.now)?;
            let (n, found, _, _, _) = assignment(db, k.attempt, k.generation)?;
            if found != k {
                return Err(Error::NotFound);
            }
            let answer = l.settle(n, k, p);
            l.save(db)?;
            Ok(answer)
        })
    }
    pub fn budget_state(&mut self, c: Call, n: u64) -> Result<State> {
        let outcome = self.write(c, Right::Read, b"budget", |db| {
            let l = live_ledger(db, c.now)?;
            l.save(db)?;
            l.state(n).cloned().ok_or(Error::NotFound)
        });
        self.logged(c, "budget", outcome)
    }
    pub fn close_budget(&mut self, c: Call, n: u64, verified: bool) -> Result<Answer> {
        self.write(c, Right::Execute, b"close", |db| {
            let mut l = live_ledger(db, c.now)?;
            let result = if verified {
                l.close(n)
            } else {
                l.mark_uncertain(n)
            };
            l.save(db)?;
            Ok(result)
        })
    }
    pub fn resolve(&self, c: Call, k: Key) -> Result<Holds> {
        self.ready()?;
        let db = &self.store.db;
        self.logged(
            c,
            "holds",
            check(db, c, Right::Read).and_then(|_| holds(db, &fenced_ledger(db, c.now)?, k)),
        )
    }
    /// JOIN: the trusted supervisor supplies a validated report, never a release command.
    pub fn ack_quiesced(&mut self, c: Call, f: Fact) -> Result<Holds> {
        let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, mf_wire::ALL)
            .map_err(|_| Error::Unavailable)?;
        let body = codec
            .encode(Frame {
                request: RequestId::from_raw(0),
                body: Message::Fact(f.clone()),
            })
            .map_err(|_| Error::Conflict)?;
        let attempt = u32::try_from(f.attempt()).map_err(|_| Error::NotFound)?;
        let right = if f.kind() == FactKind::StopAsked {
            Right::Cancel
        } else {
            Right::Execute
        };
        let result = self.write(c, right, &body, |db| {
            let mut ledger = fenced_ledger(db, c.now)?;
            let (n, k, _, quarantined, _) = assignment(db, attempt, f.epoch())?;
            if f.kind() == FactKind::StopAsked {
                ledger.fence(n, k);
            }
            ledger.advance(c.now);
            if f.kind() != FactKind::StopAsked
                && !matches!(
                    ledger.state(n).and_then(|s| s.ops.get(&k)),
                    Some(Answer::Admitted | Answer::CancelRequested | Answer::Released)
                )
            {
                return Err(Error::Conflict);
            }
            let mut prior = db.prepare(
                "SELECT body FROM supervisor_fact WHERE attempt=? AND epoch=? AND kind=?",
            )?;
            let mut conflict = f.certainty() != Certainty::Confirmed;
            let mut duplicate = false;
            let mut confirmed_bill = false;
            for row in prior
                .query_map(params![attempt, f.epoch() as i64, f.kind() as i32], |r| {
                    r.get::<_, Vec<u8>>(0)
                })?
            {
                let old = row?;
                if old == body {
                    duplicate = true;
                    continue;
                }
                let Message::Fact(v) = codec.decode(&old).map_err(|_| Error::RecoveryOnly)?.body
                else {
                    return Err(Error::RecoveryOnly);
                };
                confirmed_bill |=
                    v.kind() == FactKind::BillFinal && v.certainty() == Certainty::Confirmed;
                conflict |= v.sequence() == f.sequence()
                    || v.certainty() != f.certainty()
                    || v.object != f.object
                    || charges(&v) != charges(&f);
            }
            if !duplicate {
                db.execute(
                    "INSERT INTO supervisor_fact VALUES(?,?,?,?,?,?)",
                    params![
                        attempt,
                        f.epoch() as i64,
                        f.kind() as i32,
                        f.sequence() as i64,
                        body,
                        f.certainty() == Certainty::Confirmed
                    ],
                )?;
                if f.kind() == FactKind::BillFinal {
                    // Occupancy uncertainty must not suppress a verified spend.
                    if !confirmed_bill && f.certainty() == Certainty::Confirmed {
                        conflict |= ledger.bill(n, k, charges(&f)) == Answer::SettlementConflict;
                    }
                    if conflict {
                        ledger.challenge_bill(n, k, charges(&f));
                    }
                }
            }
            if conflict || quarantined {
                db.execute(
                    "UPDATE assignment SET quarantined=1 WHERE attempt=? AND epoch=?",
                    params![attempt, f.epoch() as i64],
                )?;
                ledger.dispute(n, k);
            }
            ledger.save(db)?;
            holds(db, &ledger, k)
        })?;
        if !self.recovery_stops.is_empty()
            && f.kind() == FactKind::StopAsked
            && f.certainty() == Certainty::Confirmed
        {
            self.finish_deliveries()?;
        }
        Ok(result)
    }
}
fn charges(f: &Fact) -> Amounts {
    f.used.iter().map(|x| (x.meter(), x.amount())).collect()
}
