use super::*;

/// Result of asking the budget holder to dispatch one exact claim.
pub enum Attempt {
    Finished(Box<Receipt>),
    /// The budget ended before issue.
    Exhausted,
    /// An issued job ran out of budget.
    Interrupted,
    EngineError,
    Unavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Schedule {
    Finished,
    Retained,
    NotStartedBudget,
    Interrupted,
    EngineError,
    NoRoute,
    FailedRule,
}

impl Obligation {
    pub(super) fn interrupted(&mut self, reason: Reason) {
        if matches!(self.state, State::Unverified | State::Inconclusive(_)) && !self.failed_rule() {
            self.state = State::Inconclusive(reason);
        }
    }
}

/// JOIN: the budget holder may report an unavailable engine. A dispatch
/// result cannot supply a positive state without a checked receipt.
pub fn verify(
    g: &mut ObligationGraph,
    mut dispatch: impl FnMut(&str, Route, Binding) -> Attempt,
) -> BTreeMap<String, Schedule> {
    let mut stopped = false;
    let mut report = BTreeMap::new();
    for id in g.order.clone() {
        let o = &g.checks[&id];
        let schedule = if o.failed_rule() {
            Schedule::FailedRule
        } else if o.route == Route::Unresolved {
            Schedule::NoRoute
        } else if matches!(o.state, State::Proven | State::Disproven) {
            Schedule::Retained
        } else if stopped {
            Schedule::NotStartedBudget
        } else {
            match dispatch(&id, o.route, g.binding(&id).expect("generated binding")) {
                Attempt::Finished(r) => {
                    if g.record(&id, *r).is_ok() {
                        Schedule::Finished
                    } else {
                        Schedule::EngineError
                    }
                }
                Attempt::Unavailable => Schedule::NoRoute,
                Attempt::EngineError => Schedule::EngineError,
                Attempt::Exhausted => {
                    stopped = true;
                    Schedule::NotStartedBudget
                }
                Attempt::Interrupted => {
                    stopped = true;
                    Schedule::Interrupted
                }
            }
        };
        if let Some(reason) = match schedule {
            Schedule::EngineError => Some(Reason::EngineError),
            Schedule::Interrupted => Some(Reason::Budget),
            _ => None,
        } {
            g.checks
                .get_mut(&id)
                .expect("generated claim")
                .interrupted(reason);
        }
        report.insert(id, schedule);
    }
    report
}
