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

/// Content IDs of the exact authorized input projections. The local ideal
/// template has no executable observations. Such a binding cannot qualify a
/// production numerical comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub hypotheses: ObjectId,
    pub guards: ObjectId,
    pub start: ObjectId,
    pub executable: ObjectId,
    pub arithmetic: ObjectId,
    pub reference: ObjectId,
    pub workload: ObjectId,
    pub oracle: ObjectId,
    pub closure: ObjectId,
    pub domain: ObjectId,
    pub observer: ObjectId,
    pub versions: ObjectId,
    pub policy: ObjectId,
}
impl Default for Scope {
    fn default() -> Self {
        let id = |tag: &[u8]| ObjectType::BLOB.id_of(tag);
        Self {
            hypotheses: id(b"template-hypotheses/1"),
            guards: id(b"template-guards/1"),
            start: id(b"zero-start/1"),
            executable: id(b"no-executable/1"),
            arithmetic: id(b"real-spec/1"),
            reference: id(b"template-reference/1"),
            workload: id(b"no-workload/1"),
            oracle: id(b"no-oracle/1"),
            closure: id(b"template-closure/1"),
            domain: id(b"finite-input-prefixes/1"),
            observer: id(b"zero-based-ordered-projection/1"),
            versions: id(b"template-versions/1"),
            policy: id(b"local-comparison/1"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub obligation: ObjectId,
    pub subject: ObjectId,
    pub scope: Scope,
}
impl ObligationGraph {
    pub fn binding(&self, id: &str) -> Option<Binding> {
        let obligation = self.key(id)?;
        let o = self.checks.get(id)?;
        let mut scope = self.scope;
        if !matches!(
            o.class,
            Class::Numerical | Class::Equivalence | Class::SignOff
        ) {
            let local = Scope::default();
            scope.executable = local.executable;
            scope.workload = local.workload;
            scope.reference = local.reference;
            scope.oracle = local.oracle;
        }
        let mut policy = super::super::contracts::Record::new("preset/1");
        policy.field(match self.preset {
            Preset::Strict => "strict",
            Preset::Balanced => "balanced",
            Preset::Frontier => "frontier",
        });
        policy.field(scope.policy.as_bytes());
        scope.policy = policy.finish();
        Some(Binding {
            obligation,
            subject: self.subjects[id],
            scope,
        })
    }
    /// Rebuild the requirements before considering any old evidence.
    pub fn rebind(
        &self,
        root: &Node,
        contracts: &Contracts,
        preset: Preset,
        scope: Scope,
    ) -> Result<Self, &'static str> {
        let mut next = obligations(root, contracts, preset)?;
        next.scope = scope;
        for (id, o) in &self.checks {
            if self.binding(id) == next.binding(id) {
                if let State::Inconclusive(reason) = o.state {
                    next.checks
                        .get_mut(id)
                        .expect("exact match")
                        .interrupted(reason);
                }
                for r in o.receipts() {
                    next.record(id, r.clone())?;
                }
            }
        }
        Ok(next)
    }
}

/// Only checked evidence can enter a graph. There is no production
/// constructor until the corresponding engine is connected.
///
/// ```compile_fail
/// use mf_daemon::mf_verify::obligations::{ObligationGraph,Receipt,State,Evidence};
/// fn fake(g:&ObligationGraph)->Receipt {
///     Receipt::test(g,"x/shape",State::Proven,Evidence::Replay)
/// }
/// ```
///
/// ```compile_fail
/// use mf_daemon::mf_verify::obligations::{Obligation,State};
/// fn bypass(o:&mut Obligation){o.state=State::Proven;}
/// ```
///
/// ```compile_fail
/// use mf_daemon::mf_verify::obligations::{Receipt,State};
/// fn change(r:&mut Receipt){r.state=State::Proven;}
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    binding: Binding,
    state: State,
    evidence: Evidence,
    #[cfg(test)]
    test_only: bool,
}
impl Receipt {
    /// An engine report may be too weak even to carry its claimed label.
    /// Keep it for diagnostics without crediting the label.
    fn supports_label(&self) -> bool {
        match (&self.state, self.evidence) {
            (
                State::Proven,
                Evidence::Kernel { g1_to_g4: true, .. } | Evidence::Enumeration | Evidence::Replay,
            ) => true,
            (State::ConditionallyProven(a), Evidence::Kernel { g1_to_g4: true, .. }) => {
                !a.is_empty() && !a.iter().any(|c| matches!(c, Condition::CustomAxiom(_)))
            }
            (State::EmpiricallyValidated, Evidence::Eve { workload: true, .. }) => true,
            (State::Disproven | State::NotApplicable { .. } | State::Inconclusive(_), _) => true,
            _ => false,
        }
    }
    // Keep each alternative intact. Choose a deterministic representative
    // for display only. The gate still evaluates every receipt separately.
    fn prefer(&self, current: &State) -> bool {
        match (&self.state, current) {
            (State::Disproven, _) => true,
            (State::ConditionallyProven(a), State::ConditionallyProven(b)) => {
                (a.len(), a) < (b.len(), b)
            }
            (State::Inconclusive(a), State::Inconclusive(b)) => a < b,
            (
                State::NotApplicable {
                    known: true,
                    reason,
                },
                State::Unverified,
            ) => !reason.trim().is_empty(),
            (
                State::NotApplicable {
                    known: true,
                    reason,
                },
                State::NotApplicable { reason: old, .. },
            ) => !reason.trim().is_empty() && reason < old,
            (State::NotApplicable { .. }, _) => false,
            (_, State::NotApplicable { .. }) => true,
            _ => self.state.dominates(current),
        }
    }

    #[cfg(test)]
    pub(crate) fn test(g: &ObligationGraph, id: &str, state: State, evidence: Evidence) -> Self {
        Self {
            binding: g.binding(id).unwrap(),
            state,
            evidence,
            test_only: true,
        }
    }
    pub fn binding(&self) -> Binding {
        self.binding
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
        if self.binding(id) != Some(r.binding) {
            return Err("Request a receipt for the current claim");
        }
        let o = self.checks.get_mut(id).ok_or("Select a known obligation")?;
        if o.route == Route::Unresolved || o.failed_rule() {
            return Err("Resolve the missing route or use the whole claim");
        }
        if !o.premises
            && matches!(
                r.state,
                State::Proven | State::ConditionallyProven(_) | State::EmpiricallyValidated
            )
        {
            return Err("Correct the signature or bind a claim on a valid domain");
        }
        if !o.receipts.contains(&r) {
            if r.supports_label() && r.prefer(&o.state) {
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

#[cfg(test)]
mod tests {
    use super::super::tests::width5;
    use super::*;
    #[test]
    fn every_binding_field_is_required() {
        let mut g = generate(&width5(4)).unwrap();
        let id = "x/shape";
        let good = Receipt::test(&g, id, State::Proven, Evidence::Enumeration);
        let other = ObjectType::BLOB.id_of(b"other/1");
        let changes: [fn(&mut Binding, ObjectId); 15] = [
            |b, x| b.obligation = x,
            |b, x| b.subject = x,
            |b, x| b.scope.domain = x,
            |b, x| b.scope.observer = x,
            |b, x| b.scope.versions = x,
            |b, x| b.scope.policy = x,
            |b, x| b.scope.hypotheses = x,
            |b, x| b.scope.guards = x,
            |b, x| b.scope.start = x,
            |b, x| b.scope.executable = x,
            |b, x| b.scope.arithmetic = x,
            |b, x| b.scope.reference = x,
            |b, x| b.scope.workload = x,
            |b, x| b.scope.oracle = x,
            |b, x| b.scope.closure = x,
        ];
        for change in changes {
            let mut bad = good.clone();
            change(&mut bad.binding, other);
            assert!(g.record(id, bad).is_err());
            assert_eq!(g.status(id), Some(&State::Unverified));
        }
        assert!(g.record("y/shape", good.clone()).is_err());
        g.record(id, good.clone()).unwrap();
        g.record(id, good).unwrap();
        assert_eq!(g.checks[id].receipts().len(), 1);
        assert_eq!(g.status(id), Some(&State::Proven));
    }
    #[test]
    fn only_exact_bindings_survive_reverification() {
        let mut g = generate(&width5(4)).unwrap();
        for id in ["x/shape", "y/shape", "r/edge_width"] {
            g.record(id, Receipt::test(&g, id, State::Proven, Evidence::Replay))
                .unwrap();
        }
        let next = reverify(&g, &width5(5)).unwrap();
        assert_eq!(next.status("x/shape"), Some(&State::Proven));
        assert_eq!(next.status("y/shape"), Some(&State::Unverified));
        assert_eq!(next.status("r/edge_width"), Some(&State::Unverified));
        let scope = Scope {
            workload: ObjectType::BLOB.id_of(b"changed-workload/1"),
            ..Scope::default()
        };
        let next = g
            .rebind(&width5(4), &g.contracts, Preset::Balanced, scope)
            .unwrap();
        assert_eq!(next.status("x/shape"), Some(&State::Proven));
        let next = g
            .rebind(&width5(4), &g.contracts, Preset::Strict, Scope::default())
            .unwrap();
        assert_eq!(next.status("x/shape"), Some(&State::Unverified));
    }
}
