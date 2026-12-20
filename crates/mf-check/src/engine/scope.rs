use super::*;
use forge_decision::policy::{self, Misfit};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Population {
    Number(f64),
    Bounds(Vec<f64>),
    Categories(Vec<String>),
}

/// A workload ID binds the tested inputs. The remaining fields describe the
/// operation to the calibration checker.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Workload {
    pub id: String,
    pub op: String,
    pub t: usize,
    pub d: usize,
    pub c: usize,
    pub dtype: String,
    pub device: String,
    pub implementation: String,
    pub population: BTreeMap<String, Population>,
}

/// A versioned, externally calibrated tier P threshold. No extrapolation.
#[derive(Clone, Debug)]
pub struct Calibration {
    pub id: String,
    pub workload: Workload,
    pub threshold: f64,
}

#[derive(Clone, Copy, Debug)]
pub enum Oracle<'a> {
    TierP(&'a Calibration),
    Magnitude,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Regime {
    TierP,
    Attention,
    ScanRandom,
    ScanGrid,
    ScanBand,
}

#[derive(Debug, PartialEq, Eq)]
pub struct OutOfScope(pub Vec<String>);

fn reason(message: &str) -> OutOfScope {
    OutOfScope(vec![message.into()])
}

pub(super) fn workload_key(w: &Workload) -> gate::Key {
    // Build only the typed workload the frozen scope routine reads.
    let mut key = gate::Key {
        pi: Default::default(),
        s: Default::default(),
        w: Default::default(),
    };
    let j = &mut key.w;
    j["op"] = w.op.clone().into();
    j["T"] = w.t.into();
    j["d"] = w.d.into();
    j["C"] = w.c.into();
    j["device"] = w.device.clone().into();
    j["dtype"] = w.dtype.clone().into();
    j["implementation"] = w.implementation.clone().into();
    for (k, v) in &w.population {
        j["population"][k] = match v {
            Population::Number(x) => (*x).into(),
            Population::Bounds(xs) => xs.clone().into(),
            Population::Categories(xs) => xs.clone().into(),
        };
    }
    key
}

fn ordered(population: &Population) -> bool {
    match population {
        Population::Number(n) => n.is_finite(),
        Population::Bounds(xs) => {
            matches!(xs.as_slice(), [lo, hi] if lo.is_finite() && hi.is_finite() && lo <= hi)
        }
        Population::Categories(xs) => !xs.is_empty() && xs.iter().all(|s| !s.is_empty()),
    }
}

pub(super) fn validate_workload(work: &Workload) -> Result<(), OutOfScope> {
    if [
        &work.id,
        &work.op,
        &work.dtype,
        &work.device,
        &work.implementation,
    ]
    .iter()
    .any(|s| s.is_empty())
        || [work.t, work.d, work.c].contains(&0)
        || work.population.is_empty()
    {
        return Err(reason(
            "Supply the full calibrated workload and its population.",
        ));
    }
    if !work.population.values().all(ordered) {
        return Err(reason("Supply finite ordered population bounds."));
    }
    Ok(())
}

pub fn scope_check(work: &Workload, oracle: Oracle<'_>) -> Result<Regime, OutOfScope> {
    validate_workload(work)?;
    match oracle {
        Oracle::TierP(calibration) => {
            if forge_decision::wire::format(&work.dtype).is_none()
                || calibration.id.is_empty()
                || &calibration.workload != work
                || !calibration.threshold.is_finite()
                || calibration.threshold < 0.
            {
                Err(reason(
                    "Use a matching tier P record with a finite nonnegative threshold.",
                ))
            } else {
                Ok(Regime::TierP)
            }
        }
        Oracle::Magnitude => policy::scope_check(&workload_key(work).w)
            .map(|r| match r {
                policy::Regime::Attention => Regime::Attention,
                policy::Regime::ScanRandom => Regime::ScanRandom,
                policy::Regime::ScanGrid => Regime::ScanGrid,
                policy::Regime::ScanBand => Regime::ScanBand,
            })
            .map_err(|why| match why {
                Misfit::Missing => reason("Supply the missing workload fields."),
                Misfit::Operation => reason("Use an operation with a calibration record."),
                Misfit::Implementation => reason("Use the calibrated implementation."),
                Misfit::Size => reason("Check sizes, device and dtype against the calibration."),
                Misfit::Population => reason("Supply finite ordered population bounds."),
                Misfit::Regimes(failures) => OutOfScope(
                    failures
                        .iter()
                        .map(|(r, k)| format!("Check {k} against {r:?}."))
                        .collect(),
                ),
            }),
    }
}

pub fn tier_p_threshold(policy: &Calibration, ctx: &Workload) -> Result<f64, OutOfScope> {
    scope_check(ctx, Oracle::TierP(policy))?;
    Ok(policy.threshold)
}

/// Check only the algebraic side condition for copying a dyadic weight k times.
/// With parts supplied, every k·part must recover its weight exactly. Otherwise
/// 1/k must itself be dyadic and every resulting part representable.
pub fn check_widening(
    k: u64,
    weights: &[Dyadic],
    parts: Option<&[Dyadic]>,
) -> Result<(), Diagnostic> {
    let factor = Dyadic::from_parts(i128::from(k), 0).expect("u64 fits the dyadic carrier");
    let valid = match parts {
        Some(parts) => {
            parts.len() == weights.len()
                && parts
                    .iter()
                    .zip(weights)
                    .all(|(a, w)| factor.checked_mul(*a) == Ok(*w))
        }
        None if k.is_power_of_two() => {
            let inverse = Dyadic::from_parts(1, -(k.trailing_zeros() as i32)).expect("u64 shift");
            weights.iter().all(|w| w.checked_mul(inverse).is_ok())
        }
        None => false,
    };
    if k == 0 || weights.is_empty() || !valid {
        return Err(refusal(
            13,
            "Provide an exact dyadic part for every weight or use a representable dyadic inverse.",
        ));
    }
    Ok(())
}
