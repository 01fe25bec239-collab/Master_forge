//! The budget tree, the control record and the four facts after a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Opened,
    Posted,
    Closed,
    Held,
    Replay,
    Invalid,
    Refused,
    OpConflict,
    SettlementConflict,
    CancelRequested,
    Released,
    Admitted,
    Waits,
    Stopped,
    Overflow,
    DeadlinePassed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Balance {
    pub spent: u128,
    pub held: u128,
    pub reserved: u128,
    pub excess: u128,
    pub inclusive: u128,
}
impl Balance {
    pub fn exposure(self) -> u128 {
        self.spent + self.held + self.reserved + self.excess
    }
}

/// One meter. Protect each earlier upper separately, so only its maximum matters.
pub fn assess(
    state: Balance,
    limit: u64,
    upper: u64,
    older: u64,
    covered: bool,
    expired: bool,
) -> Answer {
    if expired {
        return Answer::DeadlinePassed;
    }
    let Some(total) = u64::try_from(state.exposure())
        .ok()
        .and_then(|e| e.checked_add(upper))
    else {
        return Answer::Overflow;
    };
    if state.inclusive > u128::from(limit.saturating_sub(upper)) || upper > limit {
        Answer::Stopped
    } else if total > limit || (!covered && upper > 0 && older > limit - total) {
        Answer::Waits
    } else {
        Answer::Admitted
    }
}
use Answer::*;
use mf_wire::record::Meter;
use std::collections::BTreeMap;

pub type Amounts = BTreeMap<Meter, u64>;
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub lease: u64,
    pub generation: u64,
    pub operation: u64,
    pub attempt: u32,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub key: Key,
    pub upper: Amounts,
    pub covered_by: Option<u64>,
    pub deadline: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Posting {
    pub measurement: u64,
    pub delta: Amounts,
    pub sequence: u64,
    pub unit_version: u32,
    pub scale: u64,
    pub final_packet: bool,
    pub reconciled: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Open,
    Closed,
    Uncertain,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub phase: Phase,
    pub stopped: bool,
    pub frozen: bool,
    pub waiting: Vec<Key>,
    pub ops: BTreeMap<Key, Answer>,
    pub meters: BTreeMap<Meter, Balance>,
}
#[derive(Clone)]
struct Operation {
    request: Request,
    // Stopped also represents a budget refusal that never needed cancellation.
    cancelled_waiter: bool,
    posts: BTreeMap<u64, Posting>,
    // Preserve the original evidence even after an exact late reconciliation.
    conflicts: Vec<Posting>,
    challenged_bill: Amounts,
    // Cumulative charges have no external packet identity.
    adjustment: Amounts,
    pending_bill: Option<Amounts>,
    dispute: bool,
    close: Option<u64>,
}
impl Operation {
    fn unresolved(&self) -> impl Iterator<Item = &Posting> {
        self.conflicts.iter().filter(|p| {
            !self.posts.get(&p.measurement).is_some_and(|verified| {
                verified.reconciled
                    && !p.reconciled
                    && verified.sequence == p.sequence
                    && verified.final_packet == p.final_packet
                    && verified.delta == p.delta
            })
        })
    }
    fn disputed(&self) -> bool {
        self.dispute || self.pending_bill.is_some() || self.unresolved().next().is_some()
    }
    fn amounts(&self, m: Meter) -> (u128, u128) {
        let delta = |p: &Posting| u128::from(p.delta.get(&m).copied().unwrap_or(0));
        let spent = self.posts.values().map(delta).sum::<u128>()
            + u128::from(self.adjustment.get(&m).copied().unwrap_or(0));
        if self.close.is_some() && !self.disputed() {
            return (spent, 0);
        }
        // A revised measurement replaces the earlier amount in the upper bound.
        // Replays and alternative bodies for that identity never stack.
        let mut unpaid = BTreeMap::new();
        for p in self.unresolved() {
            let prior = self
                .posts
                .get(&p.measurement)
                .or_else(|| self.posts.values().find(|v| v.sequence == p.sequence));
            let id = prior.map_or(p.measurement, |v| v.measurement);
            let extra = delta(p).saturating_sub(prior.map_or(0, delta));
            let entry = unpaid.entry(id).or_insert(0);
            *entry = extra.max(*entry);
        }
        let bound = self
            .request
            .upper
            .get(&m)
            .max(self.challenged_bill.get(&m))
            .max(self.pending_bill.as_ref().and_then(|bill| bill.get(&m)))
            .copied()
            .unwrap_or(0);
        (
            spent,
            u128::from(bound)
                .saturating_sub(spent)
                .max(unpaid.values().sum()),
        )
    }
}
#[derive(Clone)]
struct Node {
    parent: Option<u64>,
    limit: Amounts,
    state: State,
    records: BTreeMap<Key, Operation>,
}
impl Node {
    fn new(parent: Option<u64>, limit: Amounts) -> Self {
        let meters = limit.keys().map(|&m| (m, Balance::default())).collect();
        Self {
            parent,
            limit,
            records: BTreeMap::new(),
            state: State {
                phase: Phase::Open,
                stopped: false,
                frozen: false,
                waiting: vec![],
                ops: BTreeMap::new(),
                meters,
            },
        }
    }
    fn protected(&self, m: Meter, until: Option<Key>) -> u64 {
        self.state
            .waiting
            .iter()
            .take_while(|&&k| Some(k) != until)
            .map(|k| {
                self.records[k]
                    .request
                    .upper
                    .get(&m)
                    .copied()
                    .unwrap_or(0)
                    .max(u64::from(m == Meter::Fuel))
            })
            .max()
            .unwrap_or(0)
    }
    fn expire(&mut self, now: u64) {
        for k in self.state.waiting.clone() {
            if self.records[&k].request.deadline <= now {
                self.status(k, DeadlinePassed);
            }
        }
    }
    fn cancel_waiter(&mut self, k: Key) {
        self.records.get_mut(&k).unwrap().cancelled_waiter = true;
        self.status(k, Stopped);
    }
    fn status(&mut self, k: Key, answer: Answer) {
        self.state.ops.insert(k, answer);
        if answer != Waits {
            self.state.waiting.retain(|&w| w != k);
        }
    }
}
/// Trusted event model. Exclusive mutation serializes registration, charging and rechecks.
#[derive(Clone)]
pub struct Ledger {
    nodes: BTreeMap<u64, Node>,
    order: Vec<u64>,
    now: u64,
}
impl Ledger {
    pub fn new(root: u64, limit: Amounts) -> Result<Self, Answer> {
        if limit.is_empty() || limit.contains_key(&Meter::Unspecified) {
            return Err(Invalid);
        }
        Ok(Self {
            nodes: [(root, Node::new(None, limit))].into(),
            order: vec![root],
            now: 0,
        })
    }
    pub fn state(&self, n: u64) -> Option<&State> {
        self.nodes.get(&n).map(|node| &node.state)
    }
    pub fn balance(&self, n: u64, m: Meter) -> Balance {
        self.state(n)
            .and_then(|s| s.meters.get(&m))
            .copied()
            .unwrap_or_default()
    }
    pub(crate) fn path(&self, n: u64) -> impl Iterator<Item = u64> + '_ {
        std::iter::successors(Some(n), |id| self.nodes.get(id)?.parent)
    }
    fn live(&self, n: u64) -> bool {
        self.path(n).all(|id| {
            self.state(id)
                .is_some_and(|s| s.phase == Phase::Open && !s.frozen && !s.stopped)
        })
    }
    fn refresh(&mut self) {
        // Fold child edges once, leaves first. A resident posting uses at least
        // one byte, so even usize::MAX u64 deltas fit in a u128 on these targets.
        let mut disputed = std::collections::BTreeSet::new();
        for &id in self.order.iter().rev() {
            let node = &self.nodes[&id];
            if node.records.values().any(Operation::disputed) || disputed.contains(&id) {
                disputed.insert(id);
                if node.state.phase == Phase::Closed
                    && let Some(parent) = node.parent
                {
                    disputed.insert(parent);
                }
            }
            let mut frozen = node.state.phase == Phase::Uncertain || disputed.contains(&id);
            let mut totals = BTreeMap::new();
            for (&m, &limit) in &node.limit {
                let mut b = Balance::default();
                for (k, op) in &node.records {
                    if !matches!(node.state.ops[k], Admitted | CancelRequested | Released) {
                        continue;
                    }
                    if m == Meter::Fuel {
                        b.spent +=
                            u128::from(op.request.upper.get(&m).copied().unwrap_or(0).max(1));
                        continue;
                    }
                    let (spent, reserved) = op.amounts(m);
                    b.spent += spent;
                    b.reserved += reserved;
                }
                for child in self.nodes.values().filter(|ch| ch.parent == Some(id)) {
                    let limit = child.limit[&m] as u128;
                    let cb = child.state.meters[&m];
                    if m == Meter::Fuel {
                        b.spent += limit
                    } else if child.state.phase == Phase::Closed {
                        b.spent += cb.spent;
                        b.reserved += cb.reserved;
                        frozen |= cb.reserved > 0;
                    } else {
                        b.held += limit;
                        b.excess += cb.exposure().saturating_sub(limit);
                        b.inclusive += cb.inclusive
                    }
                }
                b.inclusive += b.spent;
                frozen |= b.exposure() > limit as u128;
                totals.insert(m, b);
            }
            let state = &mut self.nodes.get_mut(&id).unwrap().state;
            state.meters = totals;
            state.frozen = frozen;
        }
    }
    pub fn open(&mut self, parent: u64, n: u64, limit: Amounts) -> Answer {
        if !self.live(parent) || self.nodes.contains_key(&n) {
            return Refused;
        }
        let p = &self.nodes[&parent];
        if p.limit.keys().ne(limit.keys()) {
            return Invalid;
        }
        let mut fits = true;
        for (&m, &amount) in &limit {
            match assess(
                p.state.meters[&m],
                p.limit[&m],
                amount,
                p.protected(m, None),
                false,
                false,
            ) {
                Overflow => return Overflow,
                Admitted => (),
                _ => fits = false,
            }
        }
        if !fits {
            return Refused;
        }
        self.nodes.insert(n, Node::new(Some(parent), limit));
        self.order.push(n);
        self.refresh();
        Opened
    }
    fn covered(&self, n: u64, req: &Request) -> bool {
        req.covered_by
            .and_then(|id| self.nodes.get(&id))
            .is_some_and(|ch| ch.parent == Some(n) && ch.state.phase != Phase::Closed)
    }
    pub fn admit_op(&mut self, n: u64, request: Request) -> Answer {
        let k = request.key;
        let Some(node) = self.nodes.get(&n) else {
            return Refused;
        };
        if let Some(old) = node.records.get(&k) {
            return if old.request == request {
                node.state.ops[&k]
            } else {
                OpConflict
            };
        }
        if request.covered_by.is_some() && !self.covered(n, &request)
            || request.upper.keys().any(|m| !node.limit.contains_key(m))
        {
            return Invalid;
        }
        let node = self.nodes.get_mut(&n).unwrap();
        node.records.insert(
            k,
            Operation {
                request,
                cancelled_waiter: false,
                posts: BTreeMap::new(),
                conflicts: vec![],
                challenged_bill: Amounts::new(),
                adjustment: Amounts::new(),
                pending_bill: None,
                dispute: false,
                close: None,
            },
        );
        node.state.waiting.push(k);
        self.evaluate(n, k, false)
    }
    fn evaluate(&mut self, n: u64, k: Key, retry: bool) -> Answer {
        let node = &self.nodes[&n];
        let req = &node.records[&k].request;
        let mut answer = Admitted;
        if req.deadline <= self.now {
            answer = DeadlinePassed
        } else if !self.live(n) {
            answer = if retry { Waits } else { Refused }
        } else {
            for (&m, &limit) in &node.limit {
                let upper = req
                    .upper
                    .get(&m)
                    .copied()
                    .unwrap_or(0)
                    .max(u64::from(m == Meter::Fuel));
                match assess(
                    node.state.meters[&m],
                    limit,
                    upper,
                    node.protected(m, Some(k)),
                    self.covered(n, req),
                    false,
                ) {
                    Overflow => {
                        answer = Overflow;
                        break;
                    }
                    Stopped => answer = Stopped,
                    Waits if answer == Admitted => answer = Waits,
                    _ => (),
                }
            }
        }
        self.nodes.get_mut(&n).unwrap().status(k, answer);
        if answer == Stopped {
            self.stop(n);
        } else if answer == Admitted {
            self.refresh();
        }
        answer
    }
    pub fn stop(&mut self, n: u64) -> Answer {
        if self.state(n).is_none_or(|s| s.phase == Phase::Closed) {
            return Refused;
        }
        for id in self.subtree(n) {
            let node = self.nodes.get_mut(&id).unwrap();
            node.state.stopped |= id == n;
            for k in std::mem::take(&mut node.state.waiting) {
                node.cancel_waiter(k);
            }
            for status in node.state.ops.values_mut() {
                if *status == Admitted {
                    *status = CancelRequested;
                }
            }
        }
        Stopped
    }
    pub fn admit(&mut self, n: u64, k: Key) -> Answer {
        match self.state(n).and_then(|s| s.ops.get(&k)).copied() {
            Some(Waits) => self.evaluate(n, k, true),
            other => other.unwrap_or(Refused),
        }
    }
    pub fn advance(&mut self, now: u64) {
        self.now = self.now.max(now);
        self.recheck()
    }
    pub fn expire(&mut self, n: u64, k: Key) -> Answer {
        let Some(node) = self.nodes.get_mut(&n) else {
            return Refused;
        };
        if node.state.ops.get(&k) != Some(&Waits) {
            return Refused;
        }
        node.status(k, DeadlinePassed);
        self.recheck();
        DeadlinePassed
    }
    // Time can advance while cancellation or recovery forbids admissions.
    pub(crate) fn expire_waiters(&mut self, now: u64) {
        self.now = self.now.max(now);
        for node in self.nodes.values_mut() {
            node.expire(self.now);
        }
    }
    /// Record the deadlines that passed at and below one node. The time of the
    /// ledger and all other work stay as they are.
    pub(crate) fn expire_below(&mut self, n: u64, now: u64) {
        for id in self.subtree(n) {
            self.nodes.get_mut(&id).unwrap().expire(self.now.max(now));
        }
    }
    fn subtree(&self, n: u64) -> Vec<u64> {
        let ids = self.nodes.keys().copied();
        ids.filter(|&id| self.path(id).any(|p| p == n)).collect()
    }
    fn recheck(&mut self) {
        self.expire_waiters(self.now);
        self.refresh();
        let mut order = self.nodes.keys().copied().collect::<Vec<_>>();
        order.sort_by_key(|n| self.nodes[n].parent.is_some());
        for id in order {
            for k in self.nodes[&id].state.waiting.clone() {
                self.admit(id, k);
            }
        }
    }
    pub fn settle(&mut self, n: u64, k: Key, p: Posting) -> Answer {
        let Some(node) = self.nodes.get_mut(&n) else {
            return Refused;
        };
        if !matches!(
            node.state.ops.get(&k),
            Some(Admitted | CancelRequested | Released)
        ) {
            return Refused;
        }
        if p.unit_version != 1
            || p.scale != 1
            || p.sequence == 0
            || p.delta
                .iter()
                .any(|(m, &x)| !node.limit.contains_key(m) || (*m == Meter::Fuel && x > 0))
        {
            return Invalid;
        }
        let op = node.records.get_mut(&k).unwrap();
        if op.posts.get(&p.measurement) == Some(&p) {
            return Replay;
        }
        let conflict = op.posts.contains_key(&p.measurement)
            || (op.close.is_some() && !p.reconciled)
            || op.posts.values().any(|v| {
                v.sequence == p.sequence
                    || (!p.reconciled
                        && ((v.final_packet && p.sequence > v.sequence)
                            || (p.final_packet && v.sequence > p.sequence)))
            });
        if conflict {
            if !op.conflicts.contains(&p) {
                op.conflicts.push(p);
            }
        } else {
            op.posts.insert(p.measurement, p);
            if let Some(total) = op.pending_bill.take() {
                self.bill(n, k, total);
            }
        }
        self.recheck();
        if conflict { SettlementConflict } else { Posted }
    }
    /// The answer to a packet which this operation already keeps.
    pub(crate) fn kept(&self, n: u64, k: Key, p: &Posting) -> Option<Answer> {
        let op = self.nodes.get(&n)?.records.get(&k)?;
        if op.posts.get(&p.measurement) == Some(p) {
            Some(Replay)
        } else {
            op.conflicts.contains(p).then_some(SettlementConflict)
        }
    }
    /// Watermark from a trusted verifier, separate from the packet's final flag.
    pub fn release(&mut self, n: u64, k: Key, watermark: u64) -> Answer {
        let Some(node) = self.nodes.get_mut(&n) else {
            return Refused;
        };
        if !matches!(
            node.state.ops.get(&k),
            Some(Admitted | CancelRequested | Released)
        ) {
            return Refused;
        }
        let op = node.records.get_mut(&k).unwrap();
        // A verified watermark can arrive during supervisor quarantine.
        // Record the same close in either order. amounts() keeps the liability
        // until all disputes clear, independently of the verified watermark.
        if op.pending_bill.is_some() || op.unresolved().next().is_some() {
            return Held;
        }
        if let Some(w) = op.close {
            if watermark == w {
                return Replay;
            }
            op.dispute = true;
            self.recheck();
            return SettlementConflict;
        }
        if op.posts.len() as u64 != watermark
            || op
                .posts
                .values()
                .any(|p| p.sequence > watermark || (p.final_packet && p.sequence != watermark))
        {
            return Held;
        }
        op.close = Some(watermark);
        node.status(k, Released);
        self.recheck();
        Released
    }
    pub fn mark_uncertain(&mut self, n: u64) -> Answer {
        let Some(node) = self.nodes.get_mut(&n) else {
            return Refused;
        };
        if node.state.phase == Phase::Closed {
            return Refused;
        }
        node.state.phase = Phase::Uncertain;
        self.recheck();
        Held
    }
    pub fn close(&mut self, n: u64) -> Answer {
        let Some(s) = self.state(n) else {
            return Refused;
        };
        if s.phase == Phase::Closed {
            return Replay;
        }
        if self.nodes[&n].records.values().any(Operation::disputed)
            || s.ops
                .values()
                .any(|a| matches!(a, Admitted | CancelRequested | Waits))
            || self
                .nodes
                .values()
                .any(|ch| ch.parent == Some(n) && ch.state.phase != Phase::Closed)
        {
            return Refused;
        }
        self.nodes.get_mut(&n).unwrap().state.phase = Phase::Closed;
        self.recheck();
        Closed
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Open(u64, u64, Amounts),
    Request(u64, Request),
    Admit(u64, Key),
    Settle(u64, Key, Posting),
    Release(u64, Key, u64),
    Stop(u64),
    Close(u64),
    Uncertain(u64),
    Expire(u64, Key),
}
impl Ledger {
    pub fn apply(&mut self, event: Event) -> Answer {
        match event {
            Event::Open(parent, n, l) => self.open(parent, n, l),
            Event::Request(n, r) => self.admit_op(n, r),
            Event::Admit(n, k) => self.admit(n, k),
            Event::Settle(n, k, p) => self.settle(n, k, p),
            Event::Release(n, k, w) => self.release(n, k, w),
            Event::Stop(n) => self.stop(n),
            Event::Close(n) => self.close(n),
            Event::Uncertain(n) => self.mark_uncertain(n),
            Event::Expire(n, k) => self.expire(n, k),
        }
    }
    pub fn trace(
        &mut self,
        events: impl IntoIterator<Item = Event>,
    ) -> Vec<(Answer, BTreeMap<u64, State>)> {
        events
            .into_iter()
            .map(|e| {
                (
                    self.apply(e),
                    self.nodes
                        .iter()
                        .map(|(&n, node)| (n, node.state.clone()))
                        .collect(),
                )
            })
            .collect()
    }
}
mod storage;

impl Ledger {
    pub(crate) fn cancel_attempt(&mut self, n: u64, k: Key) {
        if let Some(node) = self.nodes.get_mut(&n)
            && node.state.ops.get(&k) == Some(&Waits)
        {
            node.cancel_waiter(k);
        } else {
            self.fence(n, k);
        }
    }
    pub(crate) fn fence(&mut self, n: u64, k: Key) {
        if let Some(node) = self.nodes.get_mut(&n) {
            match node.state.ops.get(&k) {
                Some(Admitted) => node.status(k, CancelRequested),
                Some(Waits) => node.status(k, Refused),
                _ => (),
            }
        }
    }
    pub(crate) fn dispute(&mut self, n: u64, k: Key) {
        if let Some(op) = self
            .nodes
            .get_mut(&n)
            .and_then(|node| node.records.get_mut(&k))
        {
            op.dispute = true;
        }
        self.refresh()
    }
    pub(crate) fn remaining(&self, n: u64, k: Key, m: Meter) -> u128 {
        self.nodes[&n].records[&k].amounts(m).1
    }
    pub(crate) fn challenge_bill(&mut self, n: u64, k: Key, total: Amounts) {
        let op = self.nodes.get_mut(&n).unwrap().records.get_mut(&k).unwrap();
        for (m, value) in total {
            let entry = op.challenged_bill.entry(m).or_default();
            *entry = (*entry).max(value);
        }
        self.dispute(n, k);
    }
    pub(crate) fn bill(&mut self, n: u64, k: Key, total: Amounts) -> Answer {
        let node = self.nodes.get_mut(&n).unwrap();
        let op = node.records.get_mut(&k).unwrap();
        if op.close.is_some() {
            return Replay;
        }
        let watermark = op.posts.len() as u64;
        // Uniqueness and positive sequences are checked by settle. A missing
        // packet keeps the original total pending, including across restart.
        if op.posts.values().any(|p| p.sequence > watermark) {
            op.pending_bill = Some(total);
            self.refresh();
            return Held;
        }
        let Some(delta) = op.adjustment_for(&total, &node.limit) else {
            self.challenge_bill(n, k, total);
            return SettlementConflict;
        };
        op.adjustment = delta;
        op.close = Some(watermark);
        node.status(k, Released);
        self.recheck();
        Released
    }
}
impl Operation {
    fn adjustment_for(&self, total: &Amounts, limits: &Amounts) -> Option<Amounts> {
        if self
            .request
            .upper
            .iter()
            .any(|(&m, &x)| m != Meter::Fuel && x != 0 && !total.contains_key(&m))
            || total
                .iter()
                .any(|(m, &x)| !limits.contains_key(m) || (*m == Meter::Fuel && x != 0))
        {
            return None;
        }
        let mut delta = total.clone();
        for p in self.posts.values() {
            for (m, &amount) in &p.delta {
                if amount != 0 {
                    let remaining = delta.get_mut(m)?;
                    *remaining = remaining.checked_sub(amount)?;
                }
            }
        }
        if self.posts.values().any(|p| p.final_packet) && delta.values().any(|&x| x != 0) {
            return None;
        }
        Some(delta)
    }
}
impl Ledger {
    pub(crate) fn disputed(&self, n: u64, k: Key) -> bool {
        self.nodes[&n].records[&k].disputed()
    }
    pub(crate) fn can_issue(&self, n: u64, k: Key) -> bool {
        self.live(n) && self.nodes[&n].records[&k].request.deadline > self.now
    }
}
impl Ledger {
    pub(crate) fn stop_targets(&self, node: u64) -> impl Iterator<Item = Key> + '_ {
        self.nodes
            .iter()
            .filter(move |(id, _)| self.path(**id).any(|n| n == node))
            .flat_map(|(_, n)| {
                n.state.ops.iter().filter_map(move |(&k, status)| {
                    (matches!(status, Admitted | CancelRequested | Released)
                        || n.records[&k].cancelled_waiter)
                        .then_some(k)
                })
            })
    }
    pub(crate) fn stopped(&self, node: u64) -> bool {
        self.path(node).any(|id| self.nodes[&id].state.stopped)
    }
}
