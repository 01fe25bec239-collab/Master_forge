//! Store unsigned ticks as their exact signed bit pattern. Arithmetic stays in Rust.
use super::*;
use crate::broker::{Error, Result};
use rusqlite::{Connection, params};
fn amounts(db: &Connection, kind: &str, owner: i64) -> Result<Amounts> {
    let mut stmt = db.prepare("SELECT meter,ticks FROM ledger_amount WHERE kind=? AND owner=?")?;
    let mut rows = stmt.query(params![kind, owner])?;
    let mut values = Amounts::new();
    while let Some(r) = rows.next()? {
        let m = Meter::try_from(r.get::<_, i32>(0)?).map_err(|_| Error::RecoveryOnly)?;
        values.insert(m, r.get::<_, i64>(1)? as u64);
    }
    Ok(values)
}
fn save(db: &Connection, kind: &str, owner: i64, values: &Amounts) -> Result<()> {
    for (&m, &ticks) in values {
        db.execute(
            "INSERT INTO ledger_amount VALUES(?,?,?,?)",
            params![kind, owner, m as i32, ticks as i64],
        )?;
    }
    Ok(())
}
impl Ledger {
    pub(crate) fn save(&self, db: &Connection) -> Result<()> {
        db.execute_batch(
            "DELETE FROM ledger_node;DELETE FROM ledger_op;DELETE FROM ledger_post;DELETE
            FROM ledger_amount;",
        )?;
        for (ordinal, &n) in self.order.iter().enumerate() {
            let node = &self.nodes[&n];
            let s = &node.state;
            db.execute(
                "INSERT INTO ledger_node VALUES(?,?,?,?,?,?)",
                params![
                    n as i64,
                    ordinal as i64,
                    node.parent.map(|v| v as i64),
                    format!("{:?}", s.phase),
                    s.stopped,
                    self.now as i64
                ],
            )?;
            save(db, "limit", n as i64, &node.limit)?;
            for (&k, op) in &node.records {
                db.execute(
                    "INSERT INTO ledger_op VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                    params![
                        n as i64,
                        k.lease as i64,
                        k.generation as i64,
                        k.operation as i64,
                        k.attempt,
                        op.request.deadline as i64,
                        op.request.covered_by.map(|v| v as i64),
                        format!("{:?}", s.ops[&k]),
                        s.waiting.iter().position(|&w| w == k).map(|i| i as i64),
                        op.dispute,
                        op.close.map(|v| v as i64),
                        op.cancelled_waiter
                    ],
                )?;
                let owner = db.last_insert_rowid();
                save(db, "upper", owner, &op.request.upper)?;
                save(db, "challenged", owner, &op.challenged_bill)?;
                save(db, "adjustment", owner, &op.adjustment)?;
                if let Some(total) = &op.pending_bill {
                    save(db, "pending_bill", owner, total)?;
                }
                for (p, conflict) in op
                    .posts
                    .values()
                    .map(|p| (p, false))
                    .chain(op.conflicts.iter().map(|p| (p, true)))
                {
                    db.execute(
                        "INSERT INTO ledger_post VALUES(?,?,?,?,?,?)",
                        params![
                            owner,
                            p.measurement as i64,
                            p.sequence as i64,
                            p.final_packet,
                            p.reconciled,
                            conflict
                        ],
                    )?;
                    save(db, "delta", db.last_insert_rowid(), &p.delta)?;
                }
            }
        }
        Ok(())
    }
    pub(crate) fn load(db: &Connection) -> Result<Self> {
        let mut ledger = Self {
            nodes: BTreeMap::new(),
            order: vec![],
            now: 0,
        };
        let mut stmt = db.prepare(
            "SELECT node, parent, phase, stopped, clock FROM ledger_node ORDER BY ordinal",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id = r.get::<_, i64>(0)?;
            let mut node = Node::new(
                r.get::<_, Option<i64>>(1)?.map(|n| n as u64),
                amounts(db, "limit", id)?,
            );
            node.state.phase = match r.get::<_, String>(2)?.as_str() {
                "Open" => Phase::Open,
                "Closed" => Phase::Closed,
                "Uncertain" => Phase::Uncertain,
                _ => return Err(Error::RecoveryOnly),
            };
            node.state.stopped = r.get(3)?;
            ledger.now = r.get::<_, i64>(4)? as u64;
            let mut stmt = db.prepare(
                "SELECT rowid, lease, generation, operation, attempt, deadline, covered,
            status, disputed, watermark, cancelled_waiter FROM ledger_op WHERE node=? ORDER BY waiting",
            )?;
            let mut ops = stmt.query([id])?;
            while let Some(o) = ops.next()? {
                let owner = o.get::<_, i64>(0)?;
                let key = Key {
                    lease: o.get::<_, i64>(1)? as u64,
                    generation: o.get::<_, i64>(2)? as u64,
                    operation: o.get::<_, i64>(3)? as u64,
                    attempt: o.get(4)?,
                };
                let request = Request {
                    key,
                    deadline: o.get::<_, i64>(5)? as u64,
                    covered_by: o.get::<_, Option<i64>>(6)?.map(|v| v as u64),
                    upper: amounts(db, "upper", owner)?,
                };
                let status = o.get::<_, String>(7)?;
                let answer = [
                    Waits,
                    Admitted,
                    Stopped,
                    CancelRequested,
                    Released,
                    Refused,
                    Invalid,
                    Overflow,
                    DeadlinePassed,
                ]
                .into_iter()
                .find(|a| format!("{a:?}") == status)
                .ok_or(Error::RecoveryOnly)?;
                node.state.ops.insert(key, answer);
                if answer == Waits {
                    node.state.waiting.push(key);
                }
                let mut op = Operation {
                    request,
                    posts: BTreeMap::new(),
                    dispute: o.get(8)?,
                    cancelled_waiter: o.get(10)?,
                    conflicts: vec![],
                    challenged_bill: amounts(db, "challenged", owner)?,
                    adjustment: amounts(db, "adjustment", owner)?,
                    pending_bill: {
                        let total = amounts(db, "pending_bill", owner)?;
                        (!total.is_empty()).then_some(total)
                    },
                    close: o.get::<_, Option<i64>>(9)?.map(|v| v as u64),
                };
                let mut stmt = db.prepare(
                    "SELECT rowid, measurement, sequence, final, reconciled, conflict FROM ledger_post WHERE
            op=? ORDER BY rowid",
                )?;
                let mut posts = stmt.query([owner])?;
                while let Some(p) = posts.next()? {
                    let measurement = p.get::<_, i64>(1)? as u64;
                    let body = Posting {
                        measurement,
                        sequence: p.get::<_, i64>(2)? as u64,
                        final_packet: p.get(3)?,
                        reconciled: p.get(4)?,
                        unit_version: 1,
                        scale: 1,
                        delta: amounts(db, "delta", p.get(0)?)?,
                    };
                    if p.get::<_, bool>(5)? {
                        op.conflicts.push(body);
                    } else {
                        op.posts.insert(measurement, body);
                    }
                }
                node.records.insert(key, op);
            }
            ledger.nodes.insert(id as u64, node);
            ledger.order.push(id as u64);
        }
        if ledger.order.is_empty() {
            return Err(Error::NotFound);
        }
        ledger.refresh();
        Ok(ledger)
    }
}
