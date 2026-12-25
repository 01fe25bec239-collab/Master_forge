use super::control::{Fences, Refused};
use super::*;
use crate::ledger::{Amounts, Answer, Key, Ledger, Phase, Posting, Request, State};
use mf_wire::{
    Codec, Frame, Message,
    record::{Certainty, Fact, FactKind, Meter},
};
pub(super) fn key_bytes(k: Key) -> Vec<u8> {
    let mut out = Vec::new();
    for n in [k.lease, k.generation, k.operation, k.attempt.into()] {
        out.extend(n.to_le_bytes());
    }
    out
}
fn amount_bytes(amounts: &Amounts) -> Vec<u8> {
    let mut out = Vec::new();
    for (&meter, amount) in amounts {
        out.extend((meter as i32).to_le_bytes());
        out.extend(amount.to_le_bytes());
    }
    out
}
const ROOT: u64 = 0;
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
    ledger.expire_waiters(now);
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
    if matches!(
        status,
        Answer::Refused | Answer::Stopped | Answer::DeadlinePassed
    ) && has(db, k, FactKind::StopAsked)?
    {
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
    /// Settle the answered local stops of these nodes: a step of its own before the
    /// request which brings it up. It records a stop that no record holds yet, moves
    /// the ledger for that stop alone, and never decides an answer. A request below
    /// it whose deadline has passed ends with its deadline. A stop with its
    /// confirmation leaves the process. One that waits for it keeps the fence.
    fn reconcile(&self, c: Call, local: &mut Fences, nodes: &[u64]) -> Result<()> {
        for &node in nodes {
            if !local.answered.contains(&node) {
                continue;
            }
            let entry = Entry::new(Operation::RecordStop, Some(c), &node.to_le_bytes());
            let mut done = false;
            // Without a verified chain this fails, and the fence stays.
            self.control()?.verify(&self.store.db)?;
            match delivery(&self.store.db, node)? {
                Some(Delivery::Pending) => (),
                Some(Delivery::Done) => done = true,
                None => self.authorized_update(c, Right::Cancel, &entry, |db| {
                    let mut ledger = Ledger::load(db)?;
                    ledger.expire_below(node, c.now);
                    if !record_stop(db, &mut ledger, node, true)? {
                        return Err(Error::NotFound);
                    }
                    ledger.save(db)?;
                    done = finish_delivery(db, &ledger, node)?;
                    Ok(())
                })?,
            }
            // The catalog keeps the stop now, also if it was refused before.
            local.refused.remove(&Refused::Node(node));
            if done {
                local.answered.remove(&node);
            }
        }
        Ok(())
    }
    /// Stop one node and all below it. If the catalog has no room for the stop,
    /// the answer is [`Error::CatalogFull`], and the stop holds only in this
    /// process until it is sent again.
    pub fn stop(&mut self, c: Call, node: u64) -> Result<Answer> {
        let db = &self.store.db;
        check(db, c, Right::Cancel)?;
        let control = self.control()?;
        let mut local = self.local_stops();
        if control.verify(db).is_err() {
            // JOIN: fence this running writer and request supervisor cancellation.
            // No durable claim can be made without the original authority.
            if Ledger::load(db)?.state(node).is_none() {
                return Ok(Answer::Refused);
            }
            local.answered.insert(node);
            return Ok(Answer::Stopped);
        }
        let answer = self.stop_in_order(c, node, &mut local);
        self.keep_refused(&answer, Refused::Node(node), &mut local);
        answer
    }
    /// A stop for which the catalog has no room still holds in this process, until
    /// the same stop has its answer or the catalog keeps it. A stop of nothing that
    /// is known holds back nothing.
    fn keep_refused<T>(&self, answer: &Result<T>, stop: Refused, local: &mut Fences) {
        // Whatever these answers are, the catalog had the room to give them.
        let answered = matches!(answer, Ok(_) | Err(Error::Conflict));
        match self.is_unwritten(stop) {
            Ok(true) if matches!(answer, Err(Error::CatalogFull(_))) => {
                local.refused.insert(stop);
            }
            Ok(unwritten) if answered || !unwritten => {
                local.refused.remove(&stop);
            }
            _ => (),
        }
    }
    fn is_unwritten(&self, stop: Refused) -> Result<bool> {
        let db = &self.store.db;
        Ok(match stop {
            Refused::Node(node) => {
                Ledger::load(db)?.state(node).is_some() && delivery(db, node)?.is_none()
            }
            Refused::Attempt { attempt, epoch } => {
                let (_, key, ..) = assignment(db, attempt, epoch)?;
                !has(db, key, FactKind::StopAsked)?
            }
        })
    }
    fn stop_in_order(&self, c: Call, node: u64, local: &mut Fences) -> Result<Answer> {
        self.reconcile(c, local, &[node])?;
        let recovery = self.store.stop_only
            || self.store.verify_pins().is_err()
            || local.has_others(Refused::Node(node));
        let entry = Entry::new(Operation::Stop, Some(c), &node.to_le_bytes());
        self.authorized_update(c, Right::Cancel, &entry, |db| {
            if let Some(kept) = repeated(db, c, &entry, "Stopped")? {
                return Ok(kept);
            }
            // The node is stopped already, and a stop never ends.
            if delivery(db, node)?.is_some() {
                return Ok(Answer::Stopped);
            }
            let mut ledger = Ledger::load(db)?;
            ledger.expire_waiters(c.now);
            if !record_stop(db, &mut ledger, node, recovery)? {
                return Ok(Answer::Refused);
            }
            if !recovery {
                fence_issuers(db, &mut ledger, c.now)?;
                ledger.advance(c.now);
            }
            ledger.save(db)?;
            finish_delivery(db, &ledger, node)?;
            Ok(Answer::Stopped)
        })
    }
    /// Open the one root budget of this scope. A retry with the same limits
    /// changes nothing. Any other second request is refused.
    pub fn fund(&mut self, c: Call, limit: Amounts) -> Result<()> {
        let entry =
            Entry::new(Operation::Fund, Some(c), &ROOT.to_le_bytes()).with(amount_bytes(&limit));
        self.write(c, Right::Execute, &entry, |db| {
            if repeated::<()>(db, c, &entry, "Done")?.is_some() {
                return Ok(());
            }
            if db.query_row("SELECT EXISTS(SELECT 1 FROM ledger_node)", [], |r| {
                r.get::<_, bool>(0)
            })? || !limit.contains_key(&Meter::Fuel)
            {
                return Err(Error::Conflict);
            }
            Ledger::new(ROOT, limit)
                .map_err(|_| Error::Conflict)?
                .save(db)
        })
    }
    pub fn delegate(&mut self, c: Call, parent: u64, n: u64, limit: Amounts) -> Result<Answer> {
        let entry = Entry::new(Operation::Delegate, Some(c), &n.to_le_bytes())
            .with(parent.to_le_bytes())
            .with(amount_bytes(&limit));
        self.write(c, Right::Execute, &entry, |db| {
            if let Some(opened) = repeated(db, c, &entry, "Opened")? {
                return Ok(opened);
            }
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
        let mut entry = Entry::new(Operation::Reserve, Some(c), &key_bytes(k))
            .with(node.to_le_bytes())
            .with(amount_bytes(&request.upper))
            .with(request.deadline.to_le_bytes());
        for n in [hold.cpu, hold.plain, hold.shared] {
            entry = entry.with(n.to_le_bytes());
        }
        if let Some(cover) = request.covered_by {
            entry = entry.with(cover.to_le_bytes());
        }
        self.write(c, Right::Execute, &entry, |db| {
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
            // A repeat reads the ledger as it stands and never moves its time.
            let mut l = if fresh {
                live_ledger(db, c.now)?
            } else {
                Ledger::load(db)?
            };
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
            if fresh {
                l.save(db)?;
                return Ok(answer);
            }
            // The answer to a repeat is the current record of the operation.
            if answer != Answer::OpConflict {
                check(db, c, Right::Read)?;
            }
            Ok(if answer == Answer::Admitted {
                Answer::Replay
            } else {
                answer
            })
        })
    }
    pub fn settle(&mut self, c: Call, k: Key, p: Posting) -> Result<Answer> {
        let mut id = key_bytes(k);
        id.extend(p.measurement.to_le_bytes());
        let entry = Entry::new(Operation::Settle, Some(c), &id)
            .with(p.sequence.to_le_bytes())
            .with(p.unit_version.to_le_bytes())
            .with(p.scale.to_le_bytes())
            .with([p.final_packet as u8, p.reconciled as u8])
            .with(amount_bytes(&p.delta));
        self.write(c, Right::Execute, &entry, |db| {
            let (n, found, _, _, _) = assignment(db, k.attempt, k.generation)?;
            if found != k {
                return Err(Error::NotFound);
            }
            // A packet that is kept, posted or disputed, moves nothing again.
            if let Some(kept) = Ledger::load(db)?.kept(n, k, &p) {
                check(db, c, Right::Read)?;
                return Ok(kept);
            }
            let mut l = live_ledger(db, c.now)?;
            let answer = l.settle(n, k, p);
            l.save(db)?;
            Ok(answer)
        })
    }
    pub fn budget_state(&mut self, c: Call, n: u64) -> Result<State> {
        self.ready()?;
        // This moves the ledger, so it takes turns with a cancellation.
        let local = self.local_stops();
        if !local.is_empty() {
            return Err(Error::RecoveryOnly);
        }
        self.logged(c, Operation::Budget, &fresh()?, &n.to_le_bytes(), |db| {
            check(db, c, Right::Read)?;
            let l = live_ledger(db, c.now)?;
            l.save(db)?;
            l.state(n).cloned().ok_or(Error::NotFound)
        })
    }
    pub fn close_budget(&mut self, c: Call, n: u64, verified: bool) -> Result<Answer> {
        let mut id = n.to_le_bytes().to_vec();
        id.push(verified as u8);
        let entry = Entry::new(Operation::Close, Some(c), &id);
        let given = if verified { "Closed" } else { "Held" };
        self.write(c, Right::Execute, &entry, |db| {
            if let Some(kept) = repeated(db, c, &entry, given)? {
                return Ok(kept);
            }
            // Another caller closed this node.
            let closed = |s: &State| s.phase == Phase::Closed;
            if verified && Ledger::load(db)?.state(n).is_some_and(closed) {
                check(db, c, Right::Read)?;
                return Ok(Answer::Replay);
            }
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
        self.logged(c, Operation::Holds, &fresh()?, &key_bytes(k), |db| {
            check(db, c, Right::Read)?;
            holds(db, &fenced_ledger(db, c.now)?, k)
        })
    }
    /// JOIN: the trusted supervisor supplies a validated report, never a release command.
    /// A repeat gives back the first holds. `resolve` gives those of now. If the
    /// catalog has no room for a report of a stop, that attempt is fenced in this
    /// process, as a node is in [`Broker::stop`]. Its node goes on afterwards.
    pub fn ack_quiesced(&mut self, c: Call, f: Fact) -> Result<Holds> {
        let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, mf_wire::ALL)
            .map_err(|_| Error::Unavailable)?;
        let body = codec
            .encode(Frame {
                request: RequestId::from_raw(0),
                body: Message::Fact(f.clone()),
            })
            .map_err(|_| Error::Conflict)?;
        let attempt = u32::try_from(f.attempt()).map_err(|_| Error::NotFound);
        let stopping = f.kind() == FactKind::StopAsked;
        let right = if stopping {
            Right::Cancel
        } else {
            self.ready()?;
            Right::Execute
        };
        let mut local = self.local_stops();
        if !stopping && !local.is_empty() {
            return Err(Error::RecoveryOnly);
        }
        let result = self.report_in_order(c, right, &f, &body, &codec, &mut local);
        if stopping && let Ok(attempt) = attempt {
            let epoch = f.epoch();
            self.keep_refused(&result, Refused::Attempt { attempt, epoch }, &mut local);
        }
        result
    }
    fn report_in_order(
        &self,
        c: Call,
        right: Right,
        f: &Fact,
        body: &[u8],
        codec: &Codec,
        local: &mut Fences,
    ) -> Result<Holds> {
        let attempt = u32::try_from(f.attempt()).map_err(|_| Error::NotFound);
        let stopping = right == Right::Cancel;
        if !local.answered.is_empty() {
            let db = &self.store.db;
            // The request below refuses an unknown assignment and records that.
            match attempt.and_then(|attempt| assignment(db, attempt, f.epoch())) {
                Ok((node, ..)) => {
                    let above: Vec<_> = Ledger::load(db)?.path(node).collect();
                    self.reconcile(c, local, &above)?;
                }
                Err(Error::NotFound) => (),
                Err(e) => return Err(e),
            }
        }
        let waits = attempt.is_ok_and(|attempt| {
            let epoch = f.epoch();
            local.has_others(Refused::Attempt { attempt, epoch })
        });
        let recovery =
            stopping && (self.store.stop_only || waits || self.store.verify_pins().is_err());
        let mut resolved = Vec::new();
        let mut id = f.attempt().to_le_bytes().to_vec();
        id.extend(f.epoch().to_le_bytes());
        id.extend((f.kind() as i32).to_le_bytes());
        id.extend(f.sequence().to_le_bytes());
        let entry = Entry::new(Operation::Fact, Some(c), &id).with(body);
        let result = self.authorized_update(c, right, &entry, |db| {
            let attempt = attempt?;
            let (n, k, _, quarantined, _) = assignment(db, attempt, f.epoch())?;
            match repeated(db, c, &entry, "Done") {
                Ok(None) => (),
                // Another body under this ID is a dispute and judged below.
                Err(Error::Conflict) => (),
                kept => return kept?.ok_or(Error::RecoveryOnly),
            }
            // Another caller sent this report.
            if db.query_row(
                "SELECT EXISTS(SELECT 1 FROM supervisor_fact WHERE attempt=? AND epoch=?
                    AND kind=? AND body=?)",
                params![attempt, f.epoch() as i64, f.kind() as i32, body],
                |r| r.get::<_, bool>(0),
            )? {
                check(db, c, Right::Read)?;
                return holds(db, &fenced_ledger(db, c.now)?, k);
            }
            let mut ledger = fenced_ledger(db, c.now)?;
            if stopping {
                ledger.cancel_attempt(n, k);
            }
            if !recovery {
                ledger.advance(c.now);
            }
            if !stopping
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
            let mut confirmed_bill = false;
            for row in prior
                .query_map(params![attempt, f.epoch() as i64, f.kind() as i32], |r| {
                    r.get::<_, Vec<u8>>(0)
                })?
            {
                let old = row?;
                let Message::Fact(v) = codec.decode(&old).map_err(|_| Error::RecoveryOnly)?.body
                else {
                    return Err(Error::RecoveryOnly);
                };
                confirmed_bill |=
                    v.kind() == FactKind::BillFinal && v.certainty() == Certainty::Confirmed;
                conflict |= v.sequence() == f.sequence()
                    || v.certainty() != f.certainty()
                    || v.object != f.object
                    || charges(&v) != charges(f);
            }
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
                    conflict |= ledger.bill(n, k, charges(f)) == Answer::SettlementConflict;
                }
                if conflict {
                    ledger.challenge_bill(n, k, charges(f));
                }
            }
            if conflict || quarantined {
                db.execute(
                    "UPDATE assignment SET quarantined=1 WHERE attempt=? AND epoch=?",
                    params![attempt, f.epoch() as i64],
                )?;
                ledger.dispute(n, k);
            }
            if stopping {
                for node in ledger.path(n) {
                    if finish_delivery(db, &ledger, node)? {
                        resolved.push(node);
                    }
                }
            }
            ledger.save(db)?;
            holds(db, &ledger, k)
        })?;
        // Unverified or failed commits must leave the process fence intact.
        for node in resolved {
            local.answered.remove(&node);
        }
        Ok(result)
    }
}

/// What the catalog keeps of the stop of one node.
#[derive(PartialEq)]
enum Delivery {
    Pending,
    Done,
}
fn delivery(db: &Connection, node: u64) -> Result<Option<Delivery>> {
    let query = "SELECT outcome='Pending' FROM stop_delivery WHERE node=?";
    let pending = db.query_row(query, [node as i64], |r| r.get(0));
    Ok(pending.optional()?.map(|pending| match pending {
        true => Delivery::Pending,
        false => Delivery::Done,
    }))
}
fn record_stop(db: &Connection, ledger: &mut Ledger, node: u64, recovery: bool) -> Result<bool> {
    // A closed child may still need a recorded cancellation outcome.
    if ledger.stop(node) != Answer::Stopped && (!recovery || ledger.state(node).is_none()) {
        return Ok(false);
    }
    db.execute(
        "INSERT OR IGNORE INTO stop_delivery(node) VALUES(?)",
        [node as i64],
    )?;
    Ok(true)
}

// The same decision applies to existing evidence and new confirmations.
// Empty subtrees need no supervisor message. Resource holds are independent.
fn finish_delivery(db: &Connection, ledger: &Ledger, node: u64) -> Result<bool> {
    match delivery(db, node)? {
        None => return Ok(false),
        Some(Delivery::Done) => return Ok(true),
        Some(Delivery::Pending) => {}
    }
    let mut delivered = db.prepare(
        "SELECT EXISTS(SELECT 1 FROM supervisor_fact
            WHERE attempt=? AND epoch=? AND kind=? AND confirmed)",
    )?;
    let mut outcome = "NoWork";
    for k in ledger.stop_targets(node) {
        if !delivered.query_row(
            params![k.attempt, k.generation as i64, FactKind::StopAsked as i32],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(false);
        }
        outcome = "Confirmed";
    }
    db.execute(
        "UPDATE stop_delivery SET outcome=? WHERE node=?",
        params![outcome, node as i64],
    )?;
    Ok(true)
}
fn charges(f: &Fact) -> Amounts {
    f.used.iter().map(|x| (x.meter(), x.amount())).collect()
}
