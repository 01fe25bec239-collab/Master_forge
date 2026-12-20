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
    Class, Condition, Evidence, Obligation, ObligationGraph, Receipt, Route, State,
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
pub fn required(p: Preset, action: Action, class: Class) -> Requirement {
    use Action::{Compile, Execute, Train};
    use Class::{Causality, Equivalence, Numerical, SignOff, Structural};
    use Preset::{Balanced, Frontier, Strict};
    use Requirement::{Absent, Disabled, Optional, Required};
    match (action, class, p) {
        (Compile | Execute | Train, Structural, Strict) => Required(Rule::Kernel),
        (Compile | Execute | Train, Structural, Balanced | Frontier) => Required(Rule::Structural),
        (Execute | Train, Causality, Strict) | (Train, Causality, Balanced) => {
            Required(Rule::Kernel)
        }
        (Execute, Causality, Balanced) => Optional(Rule::Kernel),
        (Execute | Train, Causality, Frontier) => Optional(Rule::TrustedKernel),
        (Train, Equivalence, Strict) => Required(Rule::Kernel),
        (Train, Equivalence, Balanced) | (Train, Numerical, Strict | Balanced) => {
            Required(Rule::Workload)
        }
        (Train, Equivalence | Numerical, Frontier) => Optional(Rule::Workload),
        (Train, SignOff, Strict | Balanced) => Disabled,
        (Train, SignOff, Frontier) => Required(Rule::Signed),
        _ => Absent,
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

fn admits(p: Preset, rule: Rule, class: Class, mode: Mode, r: &Receipt) -> bool {
    match (rule, r.evidence(), r.state()) {
        (Rule::Signed, Evidence::SignedReview, _) => mode == Mode::Researcher,
        (Rule::Signed, Evidence::AgentGrant, _) => mode == Mode::Agent,
        (Rule::Structural, Evidence::Enumeration | Evidence::Replay, State::Proven) => true,
        (
            Rule::Workload,
            Evidence::Eve {
                workload: true,
                numerical,
            },
            State::EmpiricallyValidated,
        ) => class != Class::Numerical || numerical,
        (
            Rule::Kernel | Rule::TrustedKernel | Rule::Structural | Rule::Workload,
            Evidence::Kernel {
                g1_to_g4: true,
                six_kernels,
                workload,
                numerical,
            },
            state,
        ) => {
            (p != Preset::Strict || six_kernels)
                && (rule != Rule::Workload
                    || (workload && (class != Class::Numerical || numerical)))
                && match state {
                    State::Proven => true,
                    State::ConditionallyProven(a) => {
                        rule == Rule::TrustedKernel
                            && !a.is_empty()
                            && a.iter().all(|x| {
                                matches!(
                                    x,
                                    Condition::NativeEval
                                        | Condition::Solver
                                        | Condition::AssumedContract
                                        | Condition::Realizable
                                )
                            })
                    }
                    _ => false,
                }
        }
        _ => false,
    }
}

pub fn explain(p: Preset, request: Request, o: &Obligation) -> Outcome {
    let req = required(p, request.action, o.class);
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
    let reason = if o.route == Route::Unresolved {
        format!(
            "Missing route for {:?} ({})",
            o.class,
            o.diagnostic.unwrap_or("unresolved")
        )
    } else if o.failed_rule() {
        "Sufficient rule failed. Check the whole subject.".into()
    } else if o.receipts().iter().any(|r| r.state() == &State::Disproven) {
        "Refuted claim. Review the counterexample.".into()
    } else if o
        .receipts()
        .iter()
        .any(|r| admits(p, rule, o.class, request.mode, r))
    {
        return Outcome {
            decision: Decision::Allow,
            satisfied: true,
            reason: "Matching evidence".into(),
        };
    } else if o.receipts().is_empty() {
        format!(
            "Missing evidence from {:?}. Obtain a checked receipt.",
            o.route
        )
    } else {
        format!("Evidence does not meet {rule:?}. Recheck this claim.")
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
    let mut outcomes = BTreeMap::new();
    for (id, o) in g.checks() {
        let outcome = if p == g.preset() {
            explain(p, request, o)
        } else {
            Outcome {
                decision: Decision::Deny,
                satisfied: false,
                reason: "Regenerate checks under the current policy.".into(),
            }
        };
        outcomes.insert(id.clone(), outcome);
    }
    let decision = outcomes
        .values()
        .map(|o| o.decision)
        .max()
        .unwrap_or(Decision::Deny);
    Report { decision, outcomes }
}
