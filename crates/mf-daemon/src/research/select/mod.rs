//! One frozen rung with equal-cost slots. The caller registers objective
//! directions, tie keys, protected allocations and the visible checkpoints.
//! Feed next_families into the following lease for round-robin access.
use super::canon::{
    Canonical, Comparison, Design, LIMIT, canonical_with_limit, refinement_mark, same,
};
use super::stats::{Probability, Random, Unit, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eligibility {
    Eligible,
    Unauthorized,
    Infeasible,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preference {
    Minimize,
    Maximize,
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub id: u64,
    pub family: u64,
    pub design: Design,
    pub eligibility: Eligibility,
    pub checkpoint: u64,
    /// Ascending registered tie key, then candidate ID.
    pub tie: u64,
    /// One slot per objective. Missing measurements cannot establish dominance.
    pub scores: Vec<Option<Value>>,
}

#[derive(Debug, Clone)]
pub struct Lease {
    pub slots: usize,
    pub factor: usize,
    pub seed: u64,
    pub chosen: Vec<u64>,
    pub confirm: Vec<u64>,
    pub controls: usize,
    pub pilots: usize,
    pub new_families: Vec<u64>,
    /// One objective ranks by its value. With several, select the Pareto
    /// frontier and break excess membership by the registered tie keys.
    pub objectives: Vec<(Unit, Preference)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Chosen,
    Confirm,
    Control,
    Pilot,
    Promote,
    Infeasible,
    Unauthorized,
    Duplicate(u64),
    /// Retry when required measurements arrive.
    Pending,
    /// Reconsider at a new frozen snapshot.
    Dominated,
    RungLimit,
    /// Retry when the lease has capacity.
    Budget,
    /// Protected pilot deferred. Retry in queue order when capacity returns.
    FamilyQueue,
}
impl Reason {
    pub fn funded(self) -> bool {
        matches!(
            self,
            Self::Chosen | Self::Confirm | Self::Control | Self::Pilot | Self::Promote
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub id: u64,
    pub checkpoint: u64,
    pub reason: Reason,
    /// Shared refinement mark for unresolved relatives. Never a deletion key.
    pub possibly_equal: Option<Vec<u8>>,
    /// Uniform inclusion probability in the independent control draw.
    pub control_probability: Probability,
    /// Control inclusion for controls. At deterministic stages this is
    /// conditional on all earlier allocations, including the control draw.
    pub probability: Probability,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlDeferral {
    pub requested: usize,
    pub funded: usize,
    /// Retry when more full-budget slots or eligible designs are available.
    pub shortfall: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub deferred_controls: Option<ControlDeferral>,
    pub decisions: Vec<Decision>,
    pub next_families: Vec<u64>,
}

fn dominates(a: &Candidate, b: &Candidate, lease: &Lease) -> bool {
    let mut better = false;
    for ((x, y), (_, direction)) in a.scores.iter().zip(&b.scores).zip(&lease.objectives) {
        let (Some(x), Some(y)) = (x, y) else {
            return false;
        };
        let (x, y) = match direction {
            Preference::Minimize => (x.amount, y.amount),
            Preference::Maximize => (y.amount, x.amount),
        };
        if x > y {
            return false;
        }
        better |= x < y;
    }
    better
}

fn validate(rows: &[Candidate], lease: &Lease) -> Result<(), &'static str> {
    if lease.factor < 2 || lease.objectives.is_empty() {
        return Err("Invalid rung. Register an objective and a factor of at least two.");
    }
    if lease.new_families.iter().collect::<BTreeSet<_>>().len() != lease.new_families.len() {
        return Err("Repeated family. Register each family once in queue order.");
    }
    if !lease.new_families.is_empty() && lease.pilots == 0 {
        return Err("Unprotected family queue. Reserve measured pilots.");
    }
    for c in rows {
        if c.eligibility != Eligibility::Eligible {
            continue;
        }
        if c.scores.len() != lease.objectives.len()
            || c.scores
                .iter()
                .zip(&lease.objectives)
                .any(|(x, (unit, _))| x.is_some_and(|v| v.unit != *unit || !v.amount.is_finite()))
        {
            return Err(
                "Invalid measurements. Supply a finite value in each registered unit or mark it missing.",
            );
        }
    }
    Ok(())
}

/// Deduplicate before drawing. Give mandatory choices precedence over
/// aliases so a relabelling cannot displace a registered reservation.
fn initial<'a>(
    rows: &'a [Candidate],
    lease: &Lease,
    limit: usize,
    unresolved: &mut BTreeSet<Vec<u8>>,
) -> Result<(Vec<&'a Candidate>, BTreeMap<u64, Reason>), &'static str> {
    let by_id: BTreeMap<_, _> = rows.iter().map(|c| (c.id, c)).collect();
    if by_id.len() != rows.len() {
        return Err("Duplicate candidate ID. Freeze a unique ID for each row.");
    }
    let mut reasons = BTreeMap::new();
    for (ids, reason) in [
        (&lease.chosen, Reason::Chosen),
        (&lease.confirm, Reason::Confirm),
    ] {
        for id in ids {
            if by_id
                .get(id)
                .is_none_or(|c| c.eligibility != Eligibility::Eligible)
                || reasons.insert(*id, reason).is_some()
            {
                return Err(
                    "Invalid reservation. Use distinct eligible candidates for choices and confirmations.",
                );
            }
        }
    }
    let mut order: Vec<_> = by_id.values().copied().collect();
    order.sort_by_key(|c| (!reasons.contains_key(&c.id), c.id));
    let mut representatives: BTreeMap<Vec<u8>, Vec<&Candidate>> = BTreeMap::new();
    let mut pool = vec![];
    for c in order {
        if c.eligibility != Eligibility::Eligible {
            reasons.insert(
                c.id,
                if c.eligibility == Eligibility::Unauthorized {
                    Reason::Unauthorized
                } else {
                    Reason::Infeasible
                },
            );
            continue;
        }
        match canonical_with_limit(&c.design, limit) {
            Canonical::Undecided(mark) => {
                unresolved.insert(mark.possibly_equal);
            }
            Canonical::Decided(key) => {
                let bucket = representatives.entry(key).or_default();
                if let Some(other) = bucket
                    .iter()
                    .find(|r| matches!(same(&r.design, &c.design), Comparison::Mapping(_)))
                {
                    if reasons.insert(c.id, Reason::Duplicate(other.id)).is_some() {
                        return Err(
                            "Two reservations for equal designs. Keep one checked representative.",
                        );
                    }
                    continue;
                }
                bucket.push(c);
            }
        }
        // An undecided comparison always keeps both candidates eligible.
        if !reasons.contains_key(&c.id) {
            pool.push(c);
        }
    }
    Ok((pool, reasons))
}

pub fn select(candidates: &[Candidate], lease: &Lease) -> Result<Selection, &'static str> {
    select_with_limit(candidates, lease, LIMIT)
}

fn select_with_limit(
    candidates: &[Candidate],
    lease: &Lease,
    limit: usize,
) -> Result<Selection, &'static str> {
    validate(candidates, lease)?;
    let mut unresolved = BTreeSet::new();
    let (mut pool, mut reasons) = initial(candidates, lease, limit, &mut unresolved)?;
    // Reservations consume slots, but their measured vectors still determine
    // the frontier. Freeze it before drawing controls or assigning pilots.
    let mut dominated = BTreeSet::new();
    if lease.objectives.len() > 1 {
        let measured: Vec<_> = candidates
            .iter()
            .filter(|c| {
                c.eligibility == Eligibility::Eligible
                    && !matches!(reasons.get(&c.id), Some(Reason::Duplicate(_)))
                    && c.scores.iter().all(Option::is_some)
            })
            .collect();
        for c in &measured {
            if measured.iter().any(|other| dominates(other, c, lease)) {
                dominated.insert(c.id);
            }
        }
    }
    let reserved = reasons.values().filter(|r| r.funded()).count();
    let n = pool.len();
    let capacity = lease.slots.saturating_sub(reserved);
    let controls = lease.controls.min(n).min(capacity);
    if controls == 0 {
        return Err(
            "No independent control can be funded. Reserve a full-budget slot and a distinct eligible candidate.",
        );
    }
    let deferred_controls = (controls < lease.controls).then_some(ControlDeferral {
        requested: lease.controls,
        funded: controls,
        shortfall: lease.controls - controls,
    });
    let mut slots = capacity - controls;
    let zero = Probability::new(0, 1)?;
    let one = Probability::new(1, 1)?;
    let draw = Probability::new(controls as u64, n as u64)?;
    let population: BTreeSet<_> = pool.iter().map(|c| c.id).collect();
    // Uniform draw on ID order independent of the measured scores.
    let mut rng = Random(lease.seed);
    for i in 0..controls {
        let j = i + rng.below(n - i);
        pool.swap(i, j);
        reasons.insert(pool[i].id, Reason::Control);
    }
    pool.drain(..controls);
    pool.sort_by_key(|c| (c.tie, c.id));
    let mut remaining = vec![];
    let mut served = vec![];
    for &family in &lease.new_families {
        let candidate = pool.iter().find(|c| c.family == family);
        if let Some(c) = candidate
            && served.len() < lease.pilots
            && slots > 0
        {
            reasons.insert(c.id, Reason::Pilot);
            served.push(family);
            slots -= 1;
        } else {
            // With no slot left, the protected candidate was deferred
            // for resources even if it already has a measured score.
            if slots == 0
                && let Some(c) = candidate
            {
                reasons.insert(c.id, Reason::FamilyQueue);
            }
            remaining.push(family);
        }
    }
    let mut completed = vec![];
    for c in pool {
        if reasons.contains_key(&c.id) {
            continue;
        }
        if c.scores.iter().any(Option::is_none) {
            reasons.insert(
                c.id,
                if remaining.contains(&c.family) {
                    Reason::FamilyQueue
                } else {
                    Reason::Pending
                },
            );
        } else {
            completed.push(c);
        }
    }

    let quota = completed.len() / lease.factor;
    let mut ranked = vec![];
    for &c in &completed {
        if dominated.contains(&c.id) {
            reasons.insert(c.id, Reason::Dominated);
        } else {
            ranked.push(c);
        }
    }
    if lease.objectives.len() == 1 {
        // Stable ordering retains the pre-registered tie order.
        ranked.sort_by(|a, b| {
            let order = a.scores[0]
                .unwrap()
                .amount
                .partial_cmp(&b.scores[0].unwrap().amount)
                .unwrap();
            match lease.objectives[0].1 {
                Preference::Minimize => order,
                Preference::Maximize => order.reverse(),
            }
        });
    }
    for (i, c) in ranked.into_iter().enumerate() {
        reasons.insert(
            c.id,
            if i >= quota {
                Reason::RungLimit
            } else if i >= slots {
                Reason::Budget
            } else {
                Reason::Promote
            },
        );
    }
    remaining.extend(served);
    let mut decisions: Vec<_> = candidates
        .iter()
        .map(|c| {
            let reason = reasons[&c.id];
            Decision {
                id: c.id,
                checkpoint: c.checkpoint,
                reason,
                // A relabelling may finish within the budget even when its
                // peer does not. Report the shared mark on both records.
                possibly_equal: if unresolved.is_empty() || c.eligibility != Eligibility::Eligible {
                    None
                } else {
                    unresolved.get(&refinement_mark(&c.design)).cloned()
                },
                control_probability: if population.contains(&c.id) {
                    draw.clone()
                } else {
                    zero.clone()
                },
                probability: if reason == Reason::Control {
                    draw.clone()
                } else if reason.funded() {
                    one.clone()
                } else {
                    zero.clone()
                },
            }
        })
        .collect();
    decisions.sort_by_key(|d| d.id);
    Ok(Selection {
        deferred_controls,
        decisions,
        next_families: remaining,
    })
}

#[cfg(test)]
mod tests;
