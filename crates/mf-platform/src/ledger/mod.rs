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
    posts: BTreeMap<u64, Posting>,
    dispute: bool,
    close: Option<u64>,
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
    fn path(&self, n: u64) -> impl Iterator<Item = u64> + '_ {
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
        for &id in self.order.iter().rev() {
            let node = &self.nodes[&id];
            let mut frozen = node.state.phase == Phase::Uncertain;
            let mut totals = BTreeMap::new();
            for (&m, &limit) in &node.limit {
                let mut b = Balance::default();
                for (k, op) in &node.records {
                    if !matches!(node.state.ops[k], Admitted | CancelRequested | Released) {
                        continue;
                    }
                    let upper = op.request.upper.get(&m).copied().unwrap_or(0) as u128;
                    if m == Meter::Fuel {
                        b.spent += upper.max(1);
                        continue;
                    }
                    let actual = op
                        .posts
                        .values()
                        .map(|p| p.delta.get(&m).copied().unwrap_or(0) as u128)
                        .sum::<u128>();
                    b.spent += actual;
                    if op.close.is_none() || op.dispute {
                        b.reserved += upper.saturating_sub(actual)
                    }
                    frozen |= op.dispute;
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
        for (&m, &amount) in &limit {
            if assess(
                p.state.meters[&m],
                p.limit[&m],
                amount,
                p.protected(m, None),
                false,
                false,
            ) != Admitted
            {
                return Refused;
            }
        }
        self.nodes.insert(n, Node::new(Some(parent), limit));
        self.order.push(n);
        self.refresh();
        Opened
    }
    pub fn admit_op(&mut self, n: u64, request: Request) -> Answer {
        let k = request.key;
        let Some(node) = self.nodes.get_mut(&n) else {
            return Refused;
        };
        if let Some(old) = node.records.get(&k) {
            return if old.request == request {
                node.state.ops[&k]
            } else {
                OpConflict
            };
        }
        if request.upper.keys().any(|m| !node.limit.contains_key(m)) {
            return Invalid;
        }
        node.records.insert(
            k,
            Operation {
                request,
                posts: BTreeMap::new(),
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
                let covered = req
                    .covered_by
                    .and_then(|id| self.nodes.get(&id))
                    .is_some_and(|ch| ch.parent == Some(n) && ch.state.phase == Phase::Open);
                match assess(
                    node.state.meters[&m],
                    limit,
                    upper,
                    node.protected(m, Some(k)),
                    covered,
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
        if !self.nodes.contains_key(&n) {
            return Refused;
        }
        let ids: Vec<_> = self
            .nodes
            .keys()
            .copied()
            .filter(|&id| self.path(id).any(|p| p == n))
            .collect();
        for id in ids {
            let node = self.nodes.get_mut(&id).unwrap();
            node.state.stopped |= id == n;
            node.state.waiting.clear();
            for status in node.state.ops.values_mut() {
                *status = match *status {
                    Waits => Stopped,
                    Admitted => CancelRequested,
                    other => other,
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
    fn recheck(&mut self) {
        self.refresh();
        let mut order = self.nodes.keys().copied().collect::<Vec<_>>();
        order.sort_by_key(|n| self.nodes[n].parent.is_some());
        for id in &order {
            let node = self.nodes.get_mut(id).unwrap();
            for k in node.state.waiting.clone() {
                if node.records[&k].request.deadline <= self.now {
                    node.status(k, DeadlinePassed);
                }
            }
        }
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
            op.dispute = true;
        } else {
            op.posts.insert(p.measurement, p);
        }
        self.recheck();
        if conflict { SettlementConflict } else { Posted }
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
        if op.dispute {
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
        if s.ops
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
    pub(crate) fn remaining(&self, n: u64, k: Key, m: Meter) -> u64 {
        let op = &self.nodes[&n].records[&k];
        if op.close.is_some() && !op.dispute {
            return 0;
        }
        op.posts
            .values()
            .fold(op.request.upper.get(&m).copied().unwrap_or(0), |v, p| {
                v.saturating_sub(p.delta.get(&m).copied().unwrap_or(0))
            })
    }
    pub(crate) fn bill(&mut self, n: u64, k: Key, total: Amounts) -> Answer {
        let op = &self.nodes[&n].records[&k];
        if op.dispute
            || op.close.is_some()
            || op
                .request
                .upper
                .iter()
                .any(|(&m, &x)| m != Meter::Fuel && x != 0 && !total.contains_key(&m))
        {
            return Held;
        }
        let mut delta = total;
        for p in op.posts.values() {
            for (&m, &amount) in &p.delta {
                if amount == 0 {
                    continue;
                }
                let Some(left) = delta.get_mut(&m) else {
                    return Held;
                };
                let Some(value) = left.checked_sub(amount) else {
                    return Held;
                };
                *left = value;
            }
        }
        let seq = op.posts.len() as u64 + 1;
        let Some(measurement) = (0..=op.posts.len() as u64).find(|v| !op.posts.contains_key(v))
        else {
            return Held;
        };
        if op
            .posts
            .values()
            .any(|p| p.sequence >= seq || p.final_packet)
        {
            return Held;
        }
        let posting = Posting {
            measurement,
            delta,
            sequence: seq,
            unit_version: 1,
            scale: 1,
            final_packet: true,
            reconciled: false,
        };
        if self.settle(n, k, posting) != Posted {
            return Held;
        }
        self.release(n, k, seq)
    }
}
impl Ledger {
    pub(crate) fn disputed(&self, n: u64, k: Key) -> bool {
        self.nodes[&n].records[&k].dispute
    }
    pub(crate) fn can_issue(&self, n: u64, k: Key) -> bool {
        self.live(n) && self.nodes[&n].records[&k].request.deadline > self.now
    }
}
impl Ledger {
    pub(crate) fn stopped(&self, node: u64) -> bool {
        self.path(node).any(|id| self.nodes[&id].state.stopped)
    }
}
