use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    Kernel {
        g1_to_g4: bool,
        six_kernels: bool,
        workload: bool,
        numerical: bool,
    },
    Enumeration,
    Replay,
    Eve {
        workload: bool,
        numerical: bool,
    },
    Solver,
    External,
    Review,
    AgentGrant,
    SignedReview,
    Counterexample,
}

/// Only checked evidence can enter a graph. There is no production
/// constructor until the corresponding engine is connected.
///
/// ```compile_fail
/// use mf_daemon::mf_verify::obligations::{Receipt,State};
/// fn change(r:&mut Receipt){r.state=State::Proven;}
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    key: ObjectId,
    state: State,
    evidence: Evidence,
    #[cfg(test)]
    test_only: bool,
}
impl Receipt {
    #[cfg(test)]
    pub(crate) fn test(g: &ObligationGraph, id: &str, state: State, evidence: Evidence) -> Self {
        Self {
            key: g.keys[id],
            state,
            evidence,
            test_only: true,
        }
    }
    pub fn state(&self) -> &State {
        &self.state
    }
    pub fn evidence(&self) -> Evidence {
        self.evidence
    }
}
impl ObligationGraph {
    pub fn preset(&self) -> Preset {
        self.preset
    }
    pub fn record(&mut self, id: &str, r: Receipt) -> Result<(), &'static str> {
        if self.key(id) != Some(r.key) {
            return Err("Request a receipt for the current claim");
        }
        let o = self.checks.get_mut(id).ok_or("Select a known obligation")?;
        if o.route == Route::Unresolved || o.failed_rule() {
            return Err("Resolve the missing route or use the whole claim");
        }
        if !o.receipts.contains(&r) {
            if r.state == State::Disproven || r.state.dominates(&o.state) {
                o.state = r.state.clone();
            }
            o.receipts.push(r);
        }
        Ok(())
    }
}
impl Obligation {
    pub fn receipts(&self) -> &[Receipt] {
        &self.receipts
    }
}
