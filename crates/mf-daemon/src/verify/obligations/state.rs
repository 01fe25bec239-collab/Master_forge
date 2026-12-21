use super::*;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Condition {
    NativeEval,
    Solver,
    Realizable,
    AssumedContract,
    Hypothesis(String),
    CustomAxiom(String),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reason {
    Budget,
    EngineError,
    SufficientConditionFailed,
    UnjustifiedNotApplicable,
    UncheckedRefutation,
    Conflict,
    UnboundedFamily,
    FailedProofChecks,
    MissingWorkload,
    MissingNumericalReceipt,
    UnsupportedAssumption,
    InsufficientEvidence,
}

/// A report value, never an input to the checker cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Proven,
    ConditionallyProven(BTreeSet<Condition>),
    EmpiricallyValidated,
    Inconclusive(Reason),
    Unverified,
    Disproven,
    NotApplicable { known: bool, reason: String },
}

impl State {
    fn strength(&self) -> Option<u8> {
        match self {
            Self::Proven => Some(4),
            Self::ConditionallyProven(_) => Some(3),
            Self::EmpiricallyValidated => Some(2),
            Self::Inconclusive(_) => Some(1),
            Self::Unverified => Some(0),
            _ => None,
        }
    }
    /// Compare only after matching the exact claim and scope.
    pub fn dominates(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::ConditionallyProven(a), Self::ConditionallyProven(b)) => a.is_subset(b),
            _ => self
                .strength()
                .zip(other.strength())
                .is_some_and(|(a, b)| a >= b),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assessment {
    pub state: State,
    pub conditions: BTreeSet<Condition>,
}

pub fn conjunction(claims: &[&State]) -> Assessment {
    let mut conditions = BTreeSet::new();
    let mut weakest = None;
    for &state in claims {
        let s = match state {
            State::NotApplicable {
                known: true,
                reason,
            } if !reason.trim().is_empty() => continue,
            State::NotApplicable { .. } => &State::Inconclusive(Reason::UnjustifiedNotApplicable),
            State::ConditionallyProven(a) => {
                conditions.extend(a.iter().cloned());
                state
            }
            _ => state,
        };
        let rank = (
            s.strength(),
            if let State::Inconclusive(reason) = s {
                Some(*reason)
            } else {
                None
            },
        );
        if weakest.is_none_or(|(old, _)| rank < old) {
            weakest = Some((rank, s));
        }
    }
    let state = match weakest {
        None => State::Unverified,
        Some((_, State::ConditionallyProven(_))) => State::ConditionallyProven(conditions.clone()),
        Some((_, s)) => s.clone(),
    };
    Assessment { state, conditions }
}

impl ObligationGraph {
    pub fn status(&self, id: &str) -> Option<&State> {
        self.checks.get(id).map(Obligation::state)
    }
}
