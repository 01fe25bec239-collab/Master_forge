//! The presets. One answer for one action.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Preset {
    Strict,
    #[default]
    Balanced,
    Frontier,
}

#[cfg(test)]
mod tests;

use super::obligations::{
    Class, Condition, Evidence, Obligation, ObligationGraph, Reason, Receipt, Route, State,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Compile,
    Execute,
    Train,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Researcher,
    Agent,
}
#[derive(Clone, Copy, Debug)]
pub struct Request {
    pub action: Action,
    pub mode: Mode,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// Proven by a kernel.
    Kernel,
    /// Proven by a kernel or an exact finite check.
    Structural,
    /// Conditional kernel support under the four permitted trust types.
    TrustedKernel,
    /// Kernel or empirical validation on a declared workload.
    Workload,
    Signed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requirement {
    Required(Rule),
    Optional(Rule),
    Disabled,
    Absent,
}

impl Preset {
    /// The entire document is one preset name. There are no overrides.
    pub fn parse(name: &str) -> Result<Self, &'static str> {
        match name {
            "Strict formal" => Ok(Self::Strict),
            "Balanced research" => Ok(Self::Balanced),
            "Experimental frontier" => Ok(Self::Frontier),
            _ => Err("Choose a named preset without any other settings"),
        }
    }
}
/// One named column per preset. A missing action/class has no requirement.
struct Row {
    action: Action,
    class: Class,
    strict: Requirement,
    balanced: Requirement,
    frontier: Requirement,
}
const ROWS: &[Row] = {
    use Action::{Compile, Execute, Train};
    use Class::{Causality, Equivalence, Numerical, SignOff, Structural};
    use Requirement::{Disabled, Optional, Required};
    const K: Requirement = Required(Rule::Kernel);
    const P: Requirement = Required(Rule::Structural);
    const E: Requirement = Required(Rule::Workload);
    const TRUST: Requirement = Optional(Rule::TrustedKernel);
    &[
        Row {
            action: Compile,
            class: Structural,
            strict: K,
            balanced: P,
            frontier: P,
        },
        Row {
            action: Execute,
            class: Structural,
            strict: K,
            balanced: P,
            frontier: P,
        },
        Row {
            action: Execute,
            class: Causality,
            strict: K,
            balanced: Optional(Rule::Kernel),
            frontier: TRUST,
        },
        Row {
            action: Train,
            class: Structural,
            strict: K,
            balanced: P,
            frontier: P,
        },
        Row {
            action: Train,
            class: Causality,
            strict: K,
            balanced: K,
            frontier: TRUST,
        },
        Row {
            action: Train,
            class: Equivalence,
            strict: K,
            balanced: E,
            frontier: Optional(Rule::Workload),
        },
        Row {
            action: Train,
            class: Numerical,
            strict: E,
            balanced: E,
            frontier: Optional(Rule::Workload),
        },
        Row {
            action: Train,
            class: SignOff,
            strict: Disabled,
            balanced: Disabled,
            frontier: Required(Rule::Signed),
        },
    ]
};

pub fn required(p: Preset, action: Action, class: Class) -> Requirement {
    let Some(row) = ROWS.iter().find(|r| r.action == action && r.class == class) else {
        return Requirement::Absent;
    };
    match p {
        Preset::Strict => row.strict,
        Preset::Balanced => row.balanced,
        Preset::Frontier => row.frontier,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Decision {
    Allow,
    AllowWithWarning,
    Deny,
}
#[derive(Debug)]
pub struct Outcome {
    pub decision: Decision,
    pub satisfied: bool,
    pub reason: String,
}
#[derive(Debug)]
pub struct Report {
    pub decision: Decision,
    pub outcomes: BTreeMap<String, Outcome>,
}

fn remedy(reason: Reason) -> &'static str {
    match reason {
        Reason::FailedProofChecks => "Required proof checks failed. Repeat the kernel checks.",
        Reason::MissingWorkload => {
            "Missing declared workload. Bind the comparison to the full workload."
        }
        Reason::MissingNumericalReceipt => {
            "Missing numerical receipt. Supply the number checker's result for this observation."
        }
        Reason::UnsupportedAssumption => {
            "Unsupported assumptions. Remove custom axioms and record every permitted condition."
        }
        Reason::InsufficientEvidence => {
            "Wrong evidence kind for this claim. Use its designated checker."
        }
        Reason::UncheckedRefutation => {
            "Unchecked solver refutation. Replay the witness or supply a checked proof."
        }
        Reason::UnjustifiedNotApplicable => {
            "Invalid exemption. Identify the subject and record a justified reason."
        }
        Reason::Budget => "Budget exhausted. Retry the interrupted check with sufficient budget.",
        Reason::EngineError => "Engine failed. Correct the engine error and retry.",
        Reason::SufficientConditionFailed => "Sufficient rule failed. Check the whole subject.",
        Reason::Conflict => "Conflicting evidence. Request independent review.",
        Reason::UnboundedFamily => "Unbounded family. Specify a bounded domain.",
    }
}
fn admits(
    p: Preset,
    rule: Rule,
    class: Class,
    mode: Mode,
    r: &Receipt,
) -> Result<(), &'static str> {
    // Signatures have no mathematical floor, but an exemption is not consent.
    if rule == Rule::Signed && !matches!(r.state(), State::NotApplicable { .. }) {
        return match (mode, r.evidence()) {
            (Mode::Researcher, Evidence::SignedReview) | (Mode::Agent, Evidence::AgentGrant) => {
                Ok(())
            }
            (Mode::Researcher, _) => {
                Err("Missing signed review. Obtain the researcher's signature.")
            }
            (Mode::Agent, _) => {
                Err("Missing agent sign-off. Record the connection grant as agent-made.")
            }
        };
    }
    let state = r.checked_label(class).map_err(remedy)?;
    match state {
        State::Inconclusive(reason) => return Err(remedy(*reason)),
        State::Unverified => return Err("Check not attempted. Run the designated checker."),
        State::NotApplicable { .. } => {
            return Err("An exemption alone supplies no evidence. Check the applicable claims.");
        }
        State::Disproven => return Err("Refuted claim. Review the checked counterexample."),
        _ => {}
    }
    match r.evidence() {
        Evidence::Enumeration | Evidence::Replay if rule == Rule::Structural => Ok(()),
        Evidence::Eve { .. } if rule == Rule::Workload => Ok(()),
        Evidence::Kernel {
            six_kernels,
            workload,
            ..
        } => {
            if p == Preset::Strict && !six_kernels {
                return Err("Strict proof checks are incomplete. Replay with all six kernels.");
            }
            if rule == Rule::Workload && !workload {
                return Err(remedy(Reason::MissingWorkload));
            }
            match state {
                State::Proven => Ok(()),
                State::ConditionallyProven(a)
                    if rule == Rule::TrustedKernel
                        && a.iter().all(|x| {
                            matches!(
                                x,
                                Condition::NativeEval
                                    | Condition::Solver
                                    | Condition::AssumedContract
                                    | Condition::Realizable
                            )
                        }) =>
                {
                    Ok(())
                }
                _ => Err("Conditional proof is insufficient. Discharge the remaining assumptions."),
            }
        }
        _ => Err("Wrong evidence kind for this gate. Supply a kernel proof."),
    }
}

fn qualifies(p: Preset, rule: Rule, mode: Mode, o: &Obligation) -> Result<(), String> {
    let mut errors = std::collections::BTreeSet::new();
    for r in o.receipts() {
        // Attempt history supplies the current interruption, independently of old reports.
        if rule != Rule::Signed
            && o.attempted()
            && (r.state() == &State::Unverified || r.reported_interruption().is_some())
        {
            continue;
        }
        match admits(p, rule, o.class(), mode, r) {
            Ok(()) => return Ok(()),
            Err(reason) => {
                errors.insert(reason);
            }
        }
    }
    // A retry can be interrupted without producing a new receipt.
    if let Some(reason) = o.interruption() {
        return Err(remedy(reason).into());
    }
    if errors.is_empty() {
        return Err(match rule {
            Rule::Signed if mode == Mode::Agent => "Record the agent-made connection grant.".into(),
            Rule::Signed => "Obtain a signed review from the researcher.".into(),
            _ => format!(
                "Missing evidence from {:?}. Obtain a checked receipt.",
                o.route()
            ),
        });
    }
    Err(errors.into_iter().collect::<Vec<_>>().join(" "))
}

/// Verification covers all requested actions. Without an actor a sign-off
/// cannot stand in for a later request by a different principal.
pub(super) fn retained(p: Preset, o: &Obligation) -> bool {
    if o.class() == Class::SignOff || o.receipts().is_empty() || o.state() == &State::Disproven {
        return false;
    }
    let mut active = false;
    for row in ROWS.iter().filter(|row| row.class == o.class()) {
        if let Requirement::Required(rule) | Requirement::Optional(rule) =
            required(p, row.action, row.class)
        {
            active = true;
            if qualifies(p, rule, Mode::Researcher, o).is_err() {
                return false;
            }
        }
    }
    active
        || o.receipts()
            .iter()
            .any(|r| r.checked_label(o.class()) == Ok(&State::Proven))
}

/// Compare the preset's classes with the generated checks, so that a class
/// without any check cannot pass in silence.
fn uncovered(p: Preset, g: &ObligationGraph, action: Action) -> BTreeMap<String, Outcome> {
    ROWS.iter()
        .filter(|row| row.action == action && !g.covers(row.class))
        // The generator emits one equivalence check per applied rewrite.
        // Without a rewrite there is no transformation to compare.
        .filter(|row| row.class != Class::Equivalence)
        .filter_map(|row| {
            let (decision, name) = match required(p, action, row.class) {
                Requirement::Required(_) => (Decision::Deny, "MissingRequired"),
                Requirement::Optional(_) => (Decision::AllowWithWarning, "MissingOptional"),
                Requirement::Disabled | Requirement::Absent => return None,
            };
            let class = row.class;
            Some((
                format!("{}/{name}.{class:?}", g.root()),
                Outcome {
                    decision,
                    satisfied: false,
                    reason: format!(
                        "{name}: no {class:?} check covers the whole design. Add this clause to its contract."
                    ),
                },
            ))
        })
        .collect()
}

pub fn explain(p: Preset, g: &ObligationGraph, request: Request, id: &str) -> Outcome {
    let deny = |reason: &str| Outcome {
        decision: Decision::Deny,
        satisfied: false,
        reason: reason.into(),
    };
    if p != g.preset() {
        return deny("Policy changed. Regenerate checks under the current preset.");
    }
    let Some(o) = g.checks().get(id) else {
        return uncovered(p, g, request.action)
            .remove(id)
            .unwrap_or_else(|| {
                deny("Unknown check. Select an obligation from the current design.")
            });
    };
    let req = required(p, request.action, o.class());
    let rule = match req {
        Requirement::Absent | Requirement::Disabled => {
            return Outcome {
                decision: Decision::Allow,
                satisfied: false,
                reason: if req == Requirement::Absent {
                    "This preset asks nothing for this action and class."
                } else {
                    "This gate is disabled."
                }
                .into(),
            };
        }
        Requirement::Required(r) | Requirement::Optional(r) => r,
    };
    let reason = if o.route() == Route::Unresolved {
        format!(
            "Missing route for {:?} ({}). Resolve the template or provide a qualifying checker.",
            o.class(),
            o.diagnostic().unwrap_or("unresolved")
        )
    } else if o.failed_rule() {
        remedy(Reason::SufficientConditionFailed).into()
    } else if o.state() == &State::Disproven {
        "Refuted claim. Review the checked counterexample.".into()
    } else if let Err(reason) = qualifies(p, rule, request.mode, o) {
        reason
    } else {
        return Outcome {
            decision: Decision::Allow,
            satisfied: true,
            reason: "Matching evidence".into(),
        };
    };
    Outcome {
        decision: if matches!(req, Requirement::Required(_)) {
            Decision::Deny
        } else {
            Decision::AllowWithWarning
        },
        satisfied: false,
        reason,
    }
}

pub fn gate(p: Preset, g: &ObligationGraph, request: Request) -> Report {
    let outcomes: BTreeMap<_, _> = g
        .checks()
        .keys()
        .map(|id| (id.clone(), explain(p, g, request, id)))
        .chain(uncovered(p, g, request.action))
        .collect();
    let decision = outcomes
        .values()
        .map(|o| o.decision)
        .max()
        .unwrap_or(Decision::Deny);
    Report { decision, outcomes }
}
