//! One logical byte budget per arena. Reservations are conservative: a
//! shared body is charged to each owning snapshot. A cloned reader shares
//! that snapshot's charge until the last reader drops it.
use crate::*;
use std::{
    collections::BTreeMap,
    mem::size_of,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

#[derive(Debug)]
struct Budget {
    used: AtomicUsize,
    peak: AtomicUsize,
    limit: usize,
}
#[derive(Debug)]
pub(crate) struct Charge {
    budget: Arc<Budget>,
    pub bytes: usize,
}
impl Drop for Charge {
    fn drop(&mut self) {
        self.budget.used.fetch_sub(self.bytes, Relaxed);
    }
}
impl Budget {
    fn acquire(self: &Arc<Self>, bytes: usize) -> Result<Charge, Error> {
        if bytes == usize::MAX {
            return Err(Error::Limit);
        }
        let old = self
            .used
            .fetch_update(Relaxed, Relaxed, |used| {
                used.checked_add(bytes).filter(|&n| n <= self.limit)
            })
            .map_err(|_| Error::Limit)?;
        self.peak.fetch_max(old + bytes, Relaxed);
        Ok(Charge {
            budget: self.clone(),
            bytes,
        })
    }
}
pub(crate) struct Memory {
    budget: Arc<Budget>,
    cache: Mutex<BTreeMap<RootId, (SemDigest, Charge)>>,
}
impl Memory {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            budget: Arc::new(Budget {
                limit,
                used: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
            }),
            cache: Mutex::new(BTreeMap::new()),
        }
    }
}
impl Default for Memory {
    fn default() -> Self {
        Self::new(usize::MAX)
    }
}

impl Arena {
    pub fn used(&self) -> usize {
        self.memory.budget.used.load(Relaxed)
    }
    pub fn peak(&self) -> usize {
        self.memory.budget.peak.load(Relaxed)
    }
    pub fn limit(&self) -> usize {
        self.memory.budget.limit
    }
    pub fn cached(&self) -> usize {
        self.memory.cache.lock().unwrap().len()
    }
    // Only derived values are evicted. A failed edit may leave this cache
    // cold, but cannot retire a class, alter a reader or change an identity.
    pub(crate) fn clear_cache(&self) {
        self.memory.cache.lock().unwrap().clear()
    }
    pub(crate) fn reserve(&self, bytes: usize) -> Result<Charge, Error> {
        self.memory.budget.acquire(bytes).or_else(|_| {
            self.clear_cache();
            self.memory.budget.acquire(bytes)
        })
    }
    pub(crate) fn lookup(&self, id: RootId) -> Option<SemDigest> {
        self.memory
            .cache
            .lock()
            .unwrap()
            .get(&id)
            .map(|entry| entry.0)
    }
    pub(crate) fn remember(&self, id: RootId, digest: SemDigest) {
        let mut cache = self.memory.cache.lock().unwrap();
        if cache.len() < self.node_count().saturating_mul(3) / 5 && !cache.contains_key(&id) {
            // Include keys, reservation and tree storage as well as the digest.
            let slot = size_of::<(RootId, SemDigest, Charge)>() * 2 + size_of::<usize>() * 4;
            if let Ok(charge) = self.memory.budget.acquire(slot) {
                cache.insert(id, (digest, charge));
            }
        }
    }
}

// Measure the owned payloads, including out-of-line text, nested shapes,
// ports, class keys, site index and conservative index slack. No formatting,
// cloning or graph expansion is needed to decide whether work fits.
fn dim(d: &Dim) -> usize {
    let extra = match d {
        Dim::Var(n) => n.len(),
        Dim::Add(a, b) => dim(a).saturating_add(dim(b)),
        Dim::Scale(_, a) | Dim::Mod(a, _) | Dim::FloorDiv(a, _) => dim(a),
        Dim::Product(a, b) => a.name.len().saturating_add(b.name.len()),
        _ => 0,
    };
    size_of::<Dim>().saturating_add(extra)
}
fn ty(t: &Type) -> usize {
    let extra = match t {
        Type::Tensor(p, dims) => dims.iter().map(dim).fold(
            p.unit.as_ref().map_or(0, String::len),
            usize::saturating_add,
        ),
        Type::Scalar(p) => p.unit.as_ref().map_or(0, String::len),
        Type::Tuple(ts) => types(ts),
        Type::Key(s, _) | Type::Opaque(s, _) | Type::Term(s) | Type::Token(s) => s.len(),
        Type::Dist(t) | Type::Set(t) | Type::State(t) => ty(t),
    };
    size_of::<Type>().saturating_add(extra)
}
fn types(ts: &[Type]) -> usize {
    ts.iter().map(ty).fold(0, usize::saturating_add)
}
pub(crate) fn definition(d: &Definition) -> usize {
    [
        d.name.len(),
        d.rule.len(),
        d.effect.len(),
        size_of_val(d.commutative_operands.as_slice()),
    ]
    .into_iter()
    .fold(size_of::<Definition>(), usize::saturating_add)
}
fn payload(k: &Kind) -> usize {
    match k {
        Kind::Region(ts) => types(ts),
        Kind::Op(op) => {
            let role = match &op.role {
                Role::State(s) => s.len(),
                Role::Mechanism(slot) => slot.kind.len(),
                _ => 0,
            };
            let control = match &op.control {
                Some(Control::Random { stream }) => stream.len(),
                Some(Control::Scan { steps, .. }) => dim(steps),
                _ => 0,
            };
            [
                role,
                control,
                definition(&op.def),
                op.opaque.as_ref().map_or(0, |o| types(&o.inputs)),
            ]
            .into_iter()
            .fold(
                ty(&op.ty).saturating_add(size_of::<Op>()),
                usize::saturating_add,
            )
        }
    }
}
impl AirBuilder {
    pub(crate) fn footprint(&self) -> usize {
        let rows = self.rows.iter().chain(&self.deep);
        rows.fold(size_of::<Reader>() * 4, |sum, r| {
            sum.saturating_add(size_of::<Row>() * 4)
                .saturating_add(payload(&r.kind))
                .saturating_add(r.links.len().saturating_mul(size_of::<usize>() * 4))
        })
    }
}
// Simultaneous source, projection, validation/index work, preimages and
// destination. Limits for decoded counts are applied before reading fields.
pub(crate) fn scratch(bytes: usize) -> usize {
    bytes.saturating_mul(5)
}
pub(crate) fn decode_work<'a>(
    len: usize,
    lock: impl ExactSizeIterator<Item = &'a Definition>,
    limits: Limits,
) -> usize {
    let rows = limits.nodes.min(len / (1 + 4 + 1 + 4 + 4));
    let fields = limits.items.min(len);
    let index = lock.len().saturating_mul(size_of::<Definition>());
    let largest = lock.map(definition).max().unwrap_or(0);
    let item = size_of::<Type>().max(size_of::<Dim>());
    scratch(
        len.saturating_add(index)
            .saturating_add(
                rows.saturating_mul(largest.saturating_add(size_of::<Row>() * 4 + size_of::<Op>())),
            )
            .saturating_add(fields.saturating_mul(item)),
    )
}
