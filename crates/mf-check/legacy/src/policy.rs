//! §54.5 continuous policy rules for trusted, versioned calibration and bound records.
use crate::{Local, Q, continuous::Norms, local};
use num_traits::{Signed, Zero};
use serde_json::Value as J;

#[derive(Debug, PartialEq, Eq)]
pub enum Misfit {
    Missing,
    Operation,
    Implementation,
    Size,
    Population,
    Regimes(Vec<(Regime, &'static str)>),
}
#[derive(Debug, PartialEq, Eq)]
pub enum Regime {
    Attention,
    ScanRandom,
    ScanGrid,
    ScanBand,
}

fn range(v: &J) -> Result<(f64, f64), Misfit> {
    let number = |x: &J| {
        x.as_f64()
            .filter(|n| n.is_finite())
            .ok_or(Misfit::Population)
    };
    let (a, b) = if let Some(xs) = v.as_array() {
        let [x, y] = xs.as_slice() else {
            return Err(Misfit::Population);
        };
        (number(x)?, number(y)?)
    } else {
        let x = number(v)?;
        (x, x)
    };
    if a > b {
        Err(Misfit::Population)
    } else {
        Ok((a, b))
    }
}
pub fn scope_check(work: &J) -> Result<Regime, Misfit> {
    use Misfit::{Implementation, Missing, Operation, Population, Size};
    if [
        "op",
        "T",
        "d",
        "C",
        "dtype",
        "device",
        "implementation",
        "population",
    ]
    .iter()
    .any(|k| work[k].is_null())
    {
        return Err(Missing);
    }
    let (implementation, maxima) = match work["op"].as_str() {
        Some("attention") => ("impls.attn_online", [64, 32, 16]),
        Some("chunked_scan") => ("impls.scan_chunked", [128, 8, 32]),
        _ => return Err(Operation),
    };
    if work["implementation"] != implementation {
        return Err(Implementation);
    }
    let [t, d, c] = ["T", "d", "C"].map(|k| work[k].as_u64().unwrap_or(0));
    if work["device"] != "cpu"
        || work["dtype"] != "float32"
        || [t, d, c]
            .into_iter()
            .zip(maxima)
            .any(|(n, m)| n == 0 || n > m)
    {
        return Err(Size);
    }
    let pop = work["population"].as_object().ok_or(Population)?;
    for (k, v) in pop {
        if k != "dist" {
            range(v)?;
        }
    }
    // Pin the bits of the specified binary64 powers to avoid platform libm differences.
    let hmin = f64::from_bits(0x3e22_906d_f7db_d7af);
    let hmax = f64::from_bits(0x3fef_ff2e_4b97_d31d);
    let rel = 1.0 / 8388608.0;
    let within =
        |(a, b): (f64, f64), lo: f64, hi: f64| a >= lo * (1.0 - rel) && b <= hi * (1.0 + rel);
    let single = |v: (f64, f64), a, b| v.0 == v.1 && within(v, a, b);
    let number = |k: &str| pop.get(k).and_then(|x| range(x).ok());
    let mut failures = vec![];
    if work["op"] == "attention" {
        let valid = pop.get("dist").is_some_and(|dist| {
            let values = dist
                .as_array()
                .map_or(std::slice::from_ref(dist), Vec::as_slice);
            !values.is_empty()
                && values.iter().all(|x| x == &values[0])
                && matches!(values[0].as_str(), Some("normal" | "spike" | "increasing"))
        });
        if !valid {
            failures.push((Regime::Attention, "dist"));
        } else if !number("sigma").is_some_and(|v| single(v, 1e-3, 1e2)) {
            failures.push((Regime::Attention, "sigma"));
        } else {
            return Ok(Regime::Attention);
        }
    } else {
        let decay = number("decay");
        let b = number("b_scale");
        for regime in [Regime::ScanRandom, Regime::ScanGrid, Regime::ScanBand] {
            let grid = regime == Regime::ScanGrid;
            let band = regime == Regime::ScanBand;
            let field = if grid && ![1, 2, 31, 32, 33, 128].contains(&t) {
                "T"
            } else if grid && ![1, 4].contains(&d) {
                "d"
            } else if grid && ![1, 8, 32].contains(&c) {
                "C"
            } else if !decay.is_some_and(|v| {
                if band {
                    v.1.max(hmin) <= (v.0 / 0.9).min(hmax) * (1. + rel)
                } else if grid {
                    within(v, 1e-4, 1e-2)
                } else {
                    within(v, 0.5, 1.)
                }
            }) {
                "decay"
            } else if !b.is_some_and(|v| {
                if band {
                    single(v, 1e-3, 1e3)
                } else {
                    single(v, 1., 1.)
                }
            }) {
                "b_scale"
            } else {
                return Ok(regime);
            };
            failures.push((regime, field));
        }
    }
    Err(Misfit::Regimes(failures))
}
impl Regime {
    /// §52.6 given active (absolute error, magnitude) pairs from the calibrated workload.
    /// Move the floor to the left before squaring to eliminate sqrt(n) without rounding.
    pub fn w2(&self, n: usize, u: &Q, values: &[(Q, Q)], attested: bool) -> Option<Run> {
        if n == 0
            || u <= &Q::zero()
            || values.is_empty()
            || values
                .iter()
                .any(|(e, m)| e.is_negative() || m.is_negative())
        {
            return None;
        }
        let c = Q::from_float(if *self == Self::Attention {
            1.9360557874729272
        } else {
            2.644004663747374
        })?;
        let floor = &c / crate::Z::from(10).pow(300);
        let scale = &c * u;
        let passes = values.iter().all(|(e, m)| {
            if e <= &floor {
                return true;
            }
            let lhs = e - &floor;
            let rhs = &scale * m;
            &lhs * &lhs <= &rhs * &rhs * crate::Z::from(n)
        });
        Some(Run {
            passes,
            in_scope: attested,
        })
    }
}
#[derive(Clone, Copy)]
pub struct Run {
    pub passes: bool,
    pub in_scope: bool,
}
impl Norms {
    /// A declared target has an independent evaluation-presence flag. None denotes a nonfinite threshold.
    pub fn accuracy(
        &self,
        metric: &str,
        tau: Option<&Q>,
        evaluated: bool,
        replayed: bool,
    ) -> Local {
        let result = self.target_if_run(metric, tau, evaluated, replayed);
        let status = match result {
            "Pass" => "EmpiricallyValidated",
            "Fail" => "Disproven",
            _ => "Inconclusive",
        };
        local(status, result, "tested-inputs", "5")
    }
    pub fn w1(&self, threshold: &Q, in_scope: bool) -> Run {
        Run {
            passes: self.target("RelativeL2", Some(threshold), true) == "Pass",
            in_scope: in_scope && threshold >= &Q::zero(),
        }
    }
    pub fn screen(
        &self,
        work: &J,
        joint: bool,
        w1: Option<Run>,
        w2: Option<Run>,
        replayed: bool,
    ) -> Local {
        let scope = if joint { "joint" } else { "screen-only" };
        let hold = |r: &str| local("Inconclusive", r, scope, "4");
        if self.reference.is_zero() {
            return hold("ZeroNormNoBound");
        }
        let Some(first) = w1 else {
            return hold("MissingRequiredEvidence");
        };
        let second = if joint {
            let Some(x) = w2 else {
                return hold("MissingRequiredEvidence");
            };
            if scope_check(work).is_err() {
                return hold("NoCalibratedPolicyForScope");
            }
            x
        } else {
            first
        };
        if !first.in_scope || !second.in_scope {
            return hold("NoCalibratedPolicyForScope");
        }
        match (first.passes, second.passes) {
            (true, true) => local("EmpiricallyValidated", "Validated", scope, "4"),
            (false, false) if replayed => local("Disproven", "ThresholdExceeded", scope, "4"),
            (false, false) => hold("WitnessNotReplayed"),
            _ => hold("OracleDisagreement"),
        }
    }
}
pub struct Witness<'a> {
    pub input: &'a str,
    pub index: usize,
    pub error: Q,
    pub radius: Q,
}
pub struct Proof<'a> {
    pub id: Option<&'a str>,
    pub verified: bool,
    pub disposition: &'a str,
    pub witness: Option<Witness<'a>>,
}
pub fn bound(id: Option<&str>, evidence: Option<&Proof<'_>>) -> Local {
    let hold = |reason: &str| local("Inconclusive", reason, "certified-bound", "2");
    let Some(proof) = evidence else {
        return hold("MissingRequiredEvidence");
    };
    if id.is_none_or(str::is_empty) || id != proof.id {
        return hold("BoundNotIdentified");
    }
    if !proof.verified {
        return hold("BoundInapplicable(hypothesis)");
    }
    match proof.disposition {
        "within" => local("Proven", "WithinBound", "certified-bound", "2"),
        "exceeds"
            if proof
                .witness
                .as_ref()
                .is_some_and(|w| !w.input.is_empty() && w.error > w.radius) =>
        {
            local("Disproven", "BoundExceeded", "certified-bound", "2")
        }
        "exceeds" => hold("WitnessMissing"),
        "vacuous" => hold("BoundVacuous"),
        x => hold(&format!(
            "BoundInapplicable({})",
            x.split_once(':').map_or(x, |(_, v)| v)
        )),
    }
}
pub fn schedule(replay: Option<bool>, bound: &Local) -> Local {
    match replay {
        Some(true) => local("Proven", "ExactReplay", "exact-replay", "3"),
        Some(false) => local("Disproven", "ReplayDiffers", "exact-replay", "3"),
        None if bound.status == "Disproven" && bound.scope == "certified-bound" => {
            local("Disproven", "BoundExceeded", "certified-bound", "3")
        }
        None => local("Inconclusive", "ScheduleNotIdentified", "none", "3"),
    }
}
