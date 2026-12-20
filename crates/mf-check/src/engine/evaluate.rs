use super::*;
use forge_decision::{policy, wire};

impl Metric {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::RelativeL2 => "RelativeL2",
            Self::AbsoluteL2 => "AbsoluteL2",
        }
    }
}

// Called only after the frozen evaluator has checked the tensor layout.
fn bits(t: &Tensor, i: usize, e: usize, m: usize) -> u64 {
    let width = (1 + e + m) / 8;
    let mut bytes = [0; 8];
    bytes[..width].copy_from_slice(&t.bytes[i * width..(i + 1) * width]);
    u64::from_le_bytes(bytes)
}

#[derive(PartialEq)]
enum Class {
    Finite,
    Infinity { negative: bool },
    Nan,
}

fn class(t: &Tensor, i: usize) -> Class {
    let (e, m) = wire::format(&t.dtype).expect("validated floating dtype");
    let word = bits(t, i, e, m);
    let max = (1 << e) - 1;
    if (word >> m) & max != max {
        Class::Finite
    } else if word & ((1 << m) - 1) != 0 {
        Class::Nan
    } else {
        Class::Infinity {
            negative: word >> (m + e) != 0,
        }
    }
}

// Decode finite words directly, including signed subnormals. The frozen
// evaluator itself accumulates the aggregate squared norms.
pub(super) fn word(t: &Tensor, i: usize) -> Option<V> {
    let (e, m) = wire::format(&t.dtype)?;
    let bits = bits(t, i, e, m);
    let exp = (bits >> m) & ((1 << e) - 1);
    if exp == (1 << e) - 1 {
        return None;
    }
    let fraction = bits & ((1 << m) - 1);
    let significand = if exp == 0 {
        fraction
    } else {
        fraction | (1 << m)
    };
    let signed = if bits >> (m + e) == 0 {
        significand as i128
    } else {
        -(significand as i128)
    };
    let scale = exp.max(1) as i32 + 1 - (1 << (e - 1)) - m as i32;
    Some(exact_dyadic(signed, scale))
}

// Interpret the device type only for bound eligibility. The original
// device string remains part of the workload commitment.
fn bound_device(work: &Workload, candidate: &str) -> bool {
    let device = work.device.trim();
    let kind = match device.split_once(':') {
        None => device,
        Some((kind, index)) if !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()) => {
            kind
        }
        Some(_) => return false,
    };
    kind.eq_ignore_ascii_case("cpu")
        || (kind.eq_ignore_ascii_case("mps")
            && ![work.dtype.as_str(), candidate].iter().any(|dtype| {
                ["float32", "bfloat16", "f32", "bf16"]
                    .iter()
                    .any(|t| dtype.trim().eq_ignore_ascii_case(t))
            }))
}

struct Pairs<'a> {
    reference: &'a Tensor,
    candidate: &'a Tensor,
    mask: Option<&'a Tensor>,
    count: usize,
}
impl<'a> Pairs<'a> {
    fn new(reference: &'a Data, candidate: &'a Data) -> Self {
        let (Data::Native { tensor: r, mask }, Data::Native { tensor: y, .. }) =
            (reference, candidate)
        else {
            unreachable!("validated native inputs")
        };
        let (e, m) = wire::format(&r.dtype).expect("validated floating dtype");
        Self {
            reference: r,
            candidate: y,
            mask: mask.as_ref(),
            count: r.bytes.len() / ((1 + e + m) / 8),
        }
    }
    fn errors(&self) -> impl Iterator<Item = (usize, V)> + '_ {
        (0..self.count).filter_map(|i| {
            if self.mask.is_some_and(|mask| mask.bytes[i] == 0) {
                return None;
            }
            let (V::Ratio(a), V::Ratio(b)) = (word(self.reference, i)?, word(self.candidate, i)?)
            else {
                unreachable!()
            };
            Some((i, V::Ratio(if a > b { a - b } else { b - a })))
        })
    }

    fn first_replay_difference(&self, replay: &Tensor) -> Option<usize> {
        if replay.dtype != self.candidate.dtype
            || replay.shape != self.candidate.shape
            || replay.bytes.len() != self.candidate.bytes.len()
        {
            return None;
        }
        let (e, m) = wire::format(&replay.dtype)?;
        let width = (1 + e + m) / 8;
        replay
            .bytes
            .chunks_exact(width)
            .zip(self.candidate.bytes.chunks_exact(width))
            .enumerate()
            .find(|(i, (a, b))| self.mask.is_none_or(|mask| mask.bytes[*i] != 0) && a != b)
            .map(|(i, _)| i)
    }

    fn bound(
        &self,
        work: &Workload,
        id: Option<&str>,
        e: &Evidence,
        witness: Option<&str>,
    ) -> (Local, Option<usize>) {
        let Some(b) = &e.bound else {
            return (policy::bound(id, None), None);
        };
        let mut proof = policy::Proof {
            id: Some(&b.id),
            verified: b.hypotheses_checked
                && b.radii.len() == self.count
                && bound_device(work, &self.candidate.dtype),
            disposition: "vacuous",
            witness: None,
        };
        if proof.verified && id == proof.id {
            for (i, error) in self.errors() {
                let Some(V::Ratio(radius)) = ratio(b.radii[i]) else {
                    proof.verified = false;
                    break;
                };
                if !scope::nonnegative(b.radii[i]) {
                    proof.verified = false;
                    break;
                }
                let V::Ratio(error) = error else {
                    unreachable!()
                };
                if error > radius && proof.disposition != "exceeds" {
                    proof.disposition = "exceeds";
                    proof.witness = witness.map(|input| policy::Witness {
                        input,
                        index: i,
                        error,
                        radius,
                    });
                } else if proof.disposition == "vacuous" {
                    proof.disposition = "within";
                }
            }
        }
        (
            policy::bound(id, Some(&proof)),
            proof.witness.map(|w| w.index),
        )
    }

    fn magnitude(&self, w: &Workload, m: &Magnitudes) -> Option<policy::Run> {
        let refused = Some(policy::Run {
            passes: false,
            in_scope: false,
        });
        if scope::validate_workload(w).is_err() {
            return refused;
        }
        let Ok(regime) = policy::scope_check(&scope::workload_key(w).w) else {
            return refused;
        };
        if !m.in_scope
            || self.candidate.dtype != w.dtype
            || m.values.len() != self.count
            || m.n == 0
        {
            return refused;
        }
        let V::Ratio(u) = exact_dyadic(1, -24) else {
            unreachable!()
        };
        let mut errors = self.errors().peekable();
        let mut run = None;
        while errors.peek().is_some() {
            let mut values = Vec::new();
            for (i, error) in errors.by_ref().take(wire::LIMIT) {
                let (V::Ratio(error), Some(V::Ratio(mag))) = (error, ratio(m.values[i])) else {
                    return refused;
                };
                if !scope::nonnegative(m.values[i]) {
                    return refused;
                }
                values.push((error, mag));
            }
            let part = regime.w2(m.n, &u, &values, true)?;
            run = Some(policy::Run {
                passes: part.passes && run.is_none_or(|r: policy::Run| r.passes),
                in_scope: true,
            });
        }
        run
    }
}

fn emit_local(local: Local, check: &Check, witness: Option<&str>) -> c::Outcome {
    c::Outcome {
        check: gate::CR[check.index()].into(),
        status: local.status.into(),
        reason: local.reason.into(),
        scope: local.scope.into(),
        witness: if matches!(local.status, "Disproven" | "Fail") {
            witness.into()
        } else {
            Default::default()
        },
    }
}

pub(super) struct Comparison<'a> {
    pub spec: &'a Continuous,
    pub reference: &'a Data,
    pub candidate: &'a Data,
    pub evidence: &'a Evidence,
    pub work: &'a Workload,
}

fn oracle(run: Option<policy::Run>) -> Disposition {
    match run {
        None => Disposition::Missing,
        Some(r) if !r.in_scope => Disposition::OutOfScope,
        Some(r) if r.passes => Disposition::Pass,
        Some(_) => Disposition::Fail,
    }
}

fn disposition(local: &Local) -> Disposition {
    match local.status {
        "Proven" | "EmpiricallyValidated" => Disposition::Pass,
        "Disproven" => Disposition::Fail,
        _ if local.reason == "MissingRequiredEvidence" => Disposition::Missing,
        _ => Disposition::Inconclusive,
    }
}

impl Dispositions {
    fn requested(checks: &[Check]) -> Self {
        let mut d = Self::default();
        for check in checks {
            match check {
                Check::ScheduleConformance { .. } => {
                    d.replay = Disposition::NotEvaluated;
                    d.bound = Disposition::NotEvaluated;
                }
                Check::WithinCertifiedBound => d.bound = Disposition::NotEvaluated,
                Check::EmpiricalScreen { joint, .. } => {
                    d.screen_w1 = Disposition::NotEvaluated;
                    if *joint {
                        d.screen_w2 = Disposition::NotEvaluated;
                    }
                }
                Check::AccuracyTarget { .. } | Check::RationalAccuracyTarget { .. } => {
                    d.target = Disposition::NotEvaluated
                }
            }
        }
        d
    }
}

#[derive(Default)]
pub(super) struct Positions {
    structural: Option<usize>,
    bound: Option<usize>,
    replay: Option<usize>,
}

impl Positions {
    pub(super) fn index(&self, receipt: &gate::Receipt) -> Option<usize> {
        match receipt.reason.as_str() {
            Some("BoundExceeded") => self.bound,
            Some("ReplayDiffers") => self.replay,
            _ => self.structural,
        }
    }
}

impl Comparison<'_> {
    // Locate only the issue chosen by validate, respecting its precedence.
    // Both tensor layouts have passed validation for these three issues.
    fn structural_index(&self, issue: c::Issue) -> Option<usize> {
        use c::Issue::{MaskMismatch, NonFiniteCandidate, NonFiniteMismatch};
        if !matches!(issue, MaskMismatch | NonFiniteCandidate | NonFiniteMismatch) {
            return None;
        }
        let pairs = Pairs::new(self.reference, self.candidate);
        if issue == MaskMismatch {
            let Data::Native {
                mask: Some(mask), ..
            } = self.candidate
            else {
                return None;
            };
            if mask.dtype != "bool"
                || mask.shape != self.spec.shape
                || mask.bytes.len() != pairs.count
            {
                return None;
            }
            return mask
                .bytes
                .iter()
                .enumerate()
                .position(|(i, &b)| b != pairs.mask.map_or(1, |m| m.bytes[i]));
        }
        (0..pairs.count).find(|&i| {
            if pairs.mask.is_some_and(|m| m.bytes[i] == 0) {
                return false;
            }
            let r = class(pairs.reference, i);
            let y = class(pairs.candidate, i);
            if issue == NonFiniteMismatch {
                r != Class::Finite && r != y
            } else {
                r == Class::Finite && y != Class::Finite
            }
        })
    }

    pub fn locals(&self, row: &V, root: &str) -> (Vec<c::Outcome>, Dispositions, bool, Positions) {
        let Self {
            spec,
            evidence: e,
            work,
            ..
        } = self;
        let mut dispositions = Dispositions::requested(&spec.checks);
        // Observation::emit owns the frozen structural override. Do not
        // evaluate a metric or read optional evidence before this point.
        let active = match c::validate(row) {
            Ok(active) => active,
            Err(issue) => {
                let local = match issue {
                    c::Issue::ReferenceInvalid | c::Issue::NoObservations => Local {
                        status: "Inconclusive",
                        reason: format!("{issue:?}"),
                        scope: "none",
                        branch: "1",
                    },
                    _ => Local {
                        status: "Fail",
                        reason: format!("Structural({issue:?})"),
                        scope: "structural",
                        branch: "1",
                    },
                };
                // Observation::emit independently repeats the structural
                // check on the committed group. Reference that exact replay.
                let structural = format!("{}:{}", spec.name, root);
                return (
                    spec.checks
                        .iter()
                        .map(|q| emit_local(local.clone(), q, Some(&structural)))
                        .collect(),
                    dispositions,
                    false,
                    Positions {
                        structural: self.structural_index(issue),
                        ..Positions::default()
                    },
                );
            }
        };
        let pairs = Pairs::new(self.reference, self.candidate);
        let witness = e
            .witness
            .as_ref()
            .filter(|r| !r.id.is_empty() && active.exact(&binding::raw(&r.words)))
            .map(|r| r.id.as_str());
        let (bound, index) = pairs.bound(work, spec.bound_id.as_deref(), e, witness);
        let mut positions = Positions {
            bound: index,
            ..Positions::default()
        };
        if dispositions.bound != Disposition::NotRequested {
            dispositions.bound = disposition(&bound);
        }
        let mut warning = false;
        let norms = std::cell::OnceCell::new();
        let norms = || norms.get_or_init(|| active.norms());
        let mut results = Vec::new();
        for check in &spec.checks {
            let mut source = witness;
            let local = match check {
                Check::ScheduleConformance { schedule } => {
                    let replay = e
                        .schedule
                        .as_ref()
                        .filter(|r| r.id == *schedule)
                        .map(|r| active.exact(&binding::raw(&r.words)));
                    warning = replay == Some(true) && bound.status == "Disproven";
                    dispositions.replay = match replay {
                        Some(true) => Disposition::Pass,
                        Some(false) => {
                            positions.replay = e
                                .schedule
                                .as_ref()
                                .and_then(|r| pairs.first_replay_difference(&r.words));
                            source = Some(schedule.as_str());
                            Disposition::Fail
                        }
                        None => Disposition::Missing,
                    };
                    policy::schedule(replay, &bound)
                }
                Check::WithinCertifiedBound => bound.clone(),
                Check::AccuracyTarget {
                    metric, threshold, ..
                } => accuracy(norms(), metric.name(), *threshold, witness.is_some()),
                Check::RationalAccuracyTarget {
                    metric,
                    numerator,
                    denominator,
                    ..
                } => exact_accuracy(
                    norms(),
                    metric.name(),
                    rational(numerator, denominator),
                    witness.is_some(),
                ),
                // The relative screen stops before either oracle if its
                // denominator is zero. Keep selected oracles unevaluated.
                Check::EmpiricalScreen { joint, .. } if norms().reference == 0.into() => norms()
                    .screen(
                        &scope::workload_key(work).w,
                        *joint,
                        None,
                        None,
                        witness.is_some(),
                    ),
                Check::EmpiricalScreen { calibration, joint } => {
                    let first = e.tier_p_attested.map(|attested| {
                        let Ok(t) = tier_p_threshold(calibration, work) else {
                            return policy::Run {
                                passes: false,
                                in_scope: false,
                            };
                        };
                        let Some(V::Ratio(q)) = ratio(t) else {
                            unreachable!("finite calibration threshold")
                        };
                        norms().w1(&q, attested && pairs.candidate.dtype == work.dtype)
                    });
                    let second = e
                        .magnitude
                        .as_ref()
                        .filter(|_| *joint)
                        .and_then(|m| pairs.magnitude(work, m));
                    dispositions.screen_w1 = oracle(first);
                    if *joint {
                        dispositions.screen_w2 = oracle(second);
                    }
                    norms().screen(
                        &scope::workload_key(work).w,
                        *joint,
                        first,
                        second,
                        witness.is_some(),
                    )
                }
            };
            if matches!(
                check,
                Check::AccuracyTarget { .. } | Check::RationalAccuracyTarget { .. }
            ) {
                dispositions.target = disposition(&local);
            }
            results.push(emit_local(local, check, source));
        }
        (results, dispositions, warning, positions)
    }
}

#[test]
fn magnitude_guards_reject_unattested_mismatched_or_negative_inputs() {
    let w = Workload {
        id: "probe".into(),
        op: "attention".into(),
        t: 1,
        d: 1,
        c: 1,
        dtype: "float32".into(),
        device: "cpu".into(),
        implementation: "impls.attn_online".into(),
        population: [
            ("dist".into(), Population::Categories(vec!["normal".into()])),
            ("sigma".into(), Population::Number(1.)),
        ]
        .into(),
    };
    for (dtype, size, attested, value, valid) in [
        ("float32", 4, true, 1., true),
        ("float64", 8, true, 1., false),
        ("float32", 4, false, 1., false),
        ("float32", 4, true, -1., false),
        ("float32", 4, true, f64::INFINITY, false),
    ] {
        let t = Tensor::new(dtype, vec![1], vec![0; size]);
        let pairs = Pairs {
            reference: &t,
            candidate: &t,
            mask: None,
            count: 1,
        };
        let result = pairs.magnitude(
            &w,
            &Magnitudes {
                n: 1,
                values: vec![value],
                in_scope: attested,
            },
        );
        assert_eq!(result.map(|r| r.in_scope), Some(valid));
    }
}
