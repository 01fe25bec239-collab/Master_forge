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

pub fn scope_check(work: &Workload, oracle: Oracle<'_>) -> Result<Regime, OutOfScope> {
    if work.id.is_empty() {
        return Err(reason("Supply the calibrated workload ID."));
    }
    match oracle {
        Oracle::TierP(calibration) => {
            if calibration.id.is_empty()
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
