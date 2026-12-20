use super::*;
use mf_types::{Area, Diagnostic, ErrorCode};
use std::{collections::BTreeSet, sync::Arc};

pub(super) fn refusal(n: u16, message: &str) -> Diagnostic {
    Diagnostic::new(ErrorCode::of(Area::Check, n), message)
}

/// Trusted execution identity. The caller resolves these references before
/// comparison. Changing any component starts a distinct receipt selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub subject: String,
    pub workload: String,
    pub attempt: u64,
    pub epoch: u64,
    pub seeds: Vec<u64>,
    pub input: String,
    pub reference: String,
    pub carry: String,
    pub provenance: String,
    pub evaluator: String,
}

#[derive(Clone, Debug)]
pub struct Context {
    pub run: Run,
    pub evidence: Vec<Evidence>,
}

/// Raw, little-endian, row-major native words, with no zero or NaN normalization.
#[derive(Clone, Debug)]
pub struct Tensor {
    pub dtype: String,
    pub shape: Vec<usize>,
    pub bytes: Arc<[u8]>,
}

impl Tensor {
    pub fn new(dtype: impl Into<String>, shape: Vec<usize>, bytes: impl Into<Arc<[u8]>>) -> Self {
        Self {
            dtype: dtype.into(),
            shape,
            bytes: bytes.into(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Data {
    Native {
        tensor: Tensor,
        mask: Option<Tensor>,
    },
    Document(Vec<u8>),
}

#[derive(Clone, Debug)]
pub struct Observation {
    pub run: Run,
    pub output: String,
    pub data: Data,
}
impl Observation {
    pub fn native(run: Run, output: impl Into<String>, tensor: Tensor) -> Self {
        Self {
            run,
            output: output.into(),
            data: Data::Native { tensor, mask: None },
        }
    }
}

#[derive(Clone, Debug)]
pub struct Replay {
    pub id: String,
    pub words: Tensor,
}

/// A separately verified bound record, with a radius for each flat position.
/// The evaluator still checks identity, coverage, applicability and each error.
#[derive(Clone, Debug)]
pub struct Bound {
    pub id: String,
    pub hypotheses_checked: bool,
    pub radii: Vec<f64>,
}

/// Evidence for a calibrated magnitude run. The oracle computes errors from
/// the actual observations. A caller cannot provide its disposition.
#[derive(Clone, Debug)]
pub struct Magnitudes {
    pub n: usize,
    pub values: Vec<f64>,
    pub in_scope: bool,
}

/// Optional fields have explicit absence in the commitment. The schedule
/// replay and the replay of a counterexample have different jobs.
#[derive(Clone, Debug)]
pub struct Evidence {
    pub run: Run,
    pub output: String,
    pub schedule: Option<Replay>,
    pub bound: Option<Bound>,
    pub tier_p_attested: Option<bool>,
    pub magnitude: Option<Magnitudes>,
    pub witness: Option<Replay>,
    pub records: Vec<Vec<u8>>,
}
impl Evidence {
    pub fn new(run: Run, output: impl Into<String>) -> Self {
        Self {
            run,
            output: output.into(),
            schedule: None,
            bound: None,
            tier_p_attested: None,
            magnitude: None,
            witness: None,
            records: vec![],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Metric {
    RelativeL2,
    AbsoluteL2,
}

#[derive(Clone, Debug)]
pub enum Check {
    ScheduleConformance {
        schedule: String,
    },
    WithinCertifiedBound,
    EmpiricalScreen {
        calibration: Calibration,
        joint: bool,
    },
    AccuracyTarget {
        metric: Metric,
        threshold: f64,
        units: String,
    },
    /// Decimal integer components of an exact target. Invalid components
    /// retain their own policy identity and yield a local InvalidPolicy.
    RationalAccuracyTarget {
        metric: Metric,
        numerator: String,
        denominator: String,
        units: String,
    },
}
impl Check {
    /// Supply integer components directly, including arbitrarily long decimal strings.
    pub fn rational_accuracy_target(
        metric: Metric,
        numerator: impl ToString,
        denominator: impl ToString,
        units: impl Into<String>,
    ) -> Self {
        Self::RationalAccuracyTarget {
            metric,
            numerator: numerator.to_string(),
            denominator: denominator.to_string(),
            units: units.into(),
        }
    }
    pub(super) fn index(&self) -> usize {
        match self {
            Self::ScheduleConformance { .. } => 0,
            Self::WithinCertifiedBound => 1,
            Self::EmpiricalScreen { .. } => 2,
            Self::AccuracyTarget { .. } | Self::RationalAccuracyTarget { .. } => 3,
        }
    }
    pub(super) fn scopes(&self) -> Vec<String> {
        match self {
            Self::ScheduleConformance { .. } => {
                vec!["exact-replay".into(), "certified-bound".into()]
            }
            Self::WithinCertifiedBound => vec!["certified-bound".into()],
            Self::EmpiricalScreen { joint, .. } => {
                vec![if *joint { "joint" } else { "screen-only" }.into()]
            }
            Self::AccuracyTarget { .. } | Self::RationalAccuracyTarget { .. } => {
                vec!["tested-inputs".into()]
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Continuous {
    pub name: String,
    pub reference_dtype: String,
    pub candidate_dtype: String,
    pub shape: Vec<usize>,
    pub expect_nonfinite: bool,
    pub bound_id: Option<String>,
    pub checks: Vec<Check>,
}
#[derive(Clone, Debug)]
pub struct Discrete {
    pub name: String,
    pub check: String,
    pub declaration: Vec<u8>,
    pub accepted_scopes: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum Output {
    Continuous(Continuous),
    Discrete(Discrete),
}
impl Output {
    pub(super) fn name(&self) -> &str {
        match self {
            Self::Continuous(c) => &c.name,
            Self::Discrete(d) => &d.name,
        }
    }
}

fn float8(dtype: &str) -> bool {
    let key = dtype.trim().to_ascii_lowercase();
    key.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| {
            ["float8", "fp8", "e4m3", "e5m2", "mxfp8", "nvfp8", "f8"]
                .iter()
                .any(|prefix| token.starts_with(prefix))
        })
}

/// Immutable comparison policy, independent of receipt delivery.
#[derive(Debug)]
pub struct Policy {
    pub(super) id: String,
    pub(super) version: u64,
    pub(super) outputs: Vec<Output>,
}
impl Policy {
    pub fn new(
        id: impl Into<String>,
        version: u64,
        outputs: Vec<Output>,
    ) -> Result<Self, Diagnostic> {
        let id = id.into();
        if id.is_empty() || outputs.is_empty() {
            return Err(refusal(
                1,
                "Give the policy an ID and declare at least one output.",
            ));
        }
        let mut names = BTreeSet::new();
        for output in &outputs {
            if output.name().is_empty() || !names.insert(output.name()) {
                return Err(refusal(2, "Give every output a distinct, nonempty name."));
            }
            match output {
                Output::Discrete(d) => {
                    if !matches!(d.check.as_str(), "tokens" | "argmax" | "topk") {
                        return Err(refusal(
                            3,
                            "This discrete check is unavailable. Choose tokens, argmax or topk.",
                        ));
                    }
                    if d.accepted_scopes.iter().any(|s| {
                        !matches!(
                            s.as_str(),
                            "exact" | "certified-uncertainty" | "empirical-uncertainty"
                        )
                    }) {
                        return Err(refusal(
                            4,
                            "Invalid discrete scope. Select only exact or declared uncertainty scopes.",
                        ));
                    }
                }
                Output::Continuous(c) => {
                    if float8(&c.reference_dtype) || float8(&c.candidate_dtype) {
                        return Err(refusal(
                            14,
                            "Eight-bit floats have no numerical approval. Supply a supported native output.",
                        ));
                    }
                    if [&c.reference_dtype, &c.candidate_dtype]
                        .iter()
                        .any(|d| forge_decision::wire::format(d).is_none())
                    {
                        return Err(refusal(
                            15,
                            "Declare both outputs as float16, bfloat16, float32 or float64.",
                        ));
                    }
                    let mut seen = BTreeSet::new();
                    if c.checks.is_empty() || c.checks.iter().any(|p| !seen.insert(p.index())) {
                        return Err(refusal(
                            5,
                            "Request at least one check and request each check only once per output.",
                        ));
                    }
                    for check in &c.checks {
                        if match check {
                            Check::ScheduleConformance { schedule } => schedule.is_empty(),
                            Check::AccuracyTarget { units, .. }
                            | Check::RationalAccuracyTarget { units, .. } => units.is_empty(),
                            Check::EmpiricalScreen { calibration, .. } => calibration.id.is_empty(),
                            _ => false,
                        } {
                            return Err(refusal(
                                6,
                                "Supply the required schedule, metric units or calibration identity.",
                            ));
                        }
                    }
                }
            }
        }
        Ok(Self {
            id,
            version,
            outputs,
        })
    }
}

/// A local committed group. Retain the requirements independently of the
/// delivered slice. Delivery order, omission and duplication are observable.
#[derive(Debug)]
pub struct Group {
    pub(super) receipts: Vec<NumericReceipt>,
    pub(super) required: Requirements,
    pub(super) warnings: Vec<String>,
}
impl Group {
    /// Exact replay keeps priority even when the independently checked bound fails.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }
    pub fn required(&self) -> &Requirements {
        &self.required
    }
    pub fn receipts(&self) -> &[NumericReceipt] {
        &self.receipts
    }
}
impl std::ops::Deref for Group {
    type Target = [NumericReceipt];
    fn deref(&self) -> &Self::Target {
        self.receipts()
    }
}

/// The disposition of one evidence source, before combining the oracles.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Disposition {
    #[default]
    NotRequested,
    NotEvaluated,
    Missing,
    OutOfScope,
    Inconclusive,
    Pass,
    Fail,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Dispositions {
    pub replay: Disposition,
    pub bound: Disposition,
    pub screen_w1: Disposition,
    pub screen_w2: Disposition,
    pub target: Disposition,
}

/// A refutation's replay inputs and the declared criterion, including its
/// threshold or bound identity.
#[derive(Clone, Debug)]
pub struct WitnessRecord {
    pub id: String,
    pub input: String,
    /// Position of this output in the declared group.
    pub output_ordinal: usize,
    /// Some(i) gives the flat row-major index of the first violating element.
    /// Within a rejected top-k row, ordered constraints run from the last
    /// rank to the first. Independent set constraints run in output order.
    /// None marks a whole-output witness, including aggregate norms and
    /// invalid layouts where no individual word can be compared.
    pub output_index: Option<usize>,
    pub observed: Data,
    pub reference: Data,
    pub criterion: Output,
    pub evidence: Evidence,
}
