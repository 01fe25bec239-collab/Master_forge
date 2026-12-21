use super::super::contracts::{Clause, Contract, Contracts};
use super::super::obligations::{Kind, Node, obligations};
use super::*;
use Action::{Compile, Execute, Train};
use Class::{Causality, Equivalence, Numerical, SignOff, Structural};
use Preset::{Balanced, Frontier, Strict};

#[test]
fn all_preset_cells() {
    for (action, class, strict, balanced, frontier) in [
        (Compile, Structural, "RPK", "RPP", "RPP"),
        (Execute, Structural, "RPK", "RPP", "RPP"),
        (Execute, Causality, "RPK", "OPK", "OCKT"),
        (Train, Structural, "RPK", "RPP", "RPP"),
        (Train, Causality, "RPK", "RPK", "OCKT"),
        (Train, Equivalence, "RPK", "REeW", "OEeW"),
        (Train, Numerical, "REeW", "REeW", "OEeW"),
        (Train, SignOff, "D", "D", "RS"),
    ] {
        for (p, want) in [(Strict, strict), (Balanced, balanced), (Frontier, frontier)] {
            let r = required(p, action, class);
            let got = match r {
                Requirement::Absent => "absent".into(),
                Requirement::Disabled => "D".into(),
                Requirement::Required(rule) | Requirement::Optional(rule) => {
                    let strength = if matches!(r, Requirement::Required(_)) {
                        "R"
                    } else {
                        "O"
                    };
                    let rule = match rule {
                        Rule::Kernel => "PK",
                        Rule::Structural => "PP",
                        Rule::TrustedKernel => "CKT",
                        Rule::Workload => "EeW",
                        Rule::Signed => "S",
                    };
                    format!("{strength}{rule}")
                }
            };
            assert_eq!(got, want);
        }
    }
    assert_eq!(required(Balanced, Compile, Causality), Requirement::Absent);
    assert_eq!(Preset::default(), Balanced);
    for name in [
        "safety",
        "placement",
        "limits",
        "permissions",
        "Balanced research + permissions",
    ] {
        assert!(Preset::parse(name).is_err());
    }
}
fn sample(p: Preset) -> ObligationGraph {
    let n = Node::new("x", Kind::Token, 4, 4, vec![]);
    let mut db = Contracts::default();
    let mut c = Contract::standard(false);
    c.clauses.insert(Clause::Numeric("out".into()));
    let id = db.put_contract(c).unwrap();
    db.attach(n.subject(), id).unwrap();
    obligations(&n, &db, p).unwrap()
}
fn vote(g: &ObligationGraph, action: Action) -> Decision {
    gate(
        g.preset(),
        g,
        Request {
            action,
            mode: Mode::Researcher,
        },
    )
    .decision
}
fn put(g: &mut ObligationGraph, id: &str, s: State, k: Evidence) {
    let r = Receipt::test(g, id, s, k);
    g.record(id, r).unwrap();
}
#[test]
fn missing_numerical_only_blocks_training() {
    let mut g = sample(Balanced);
    put(&mut g, "x/shape", State::Proven, Evidence::Enumeration);
    assert_eq!(vote(&g, Compile), Decision::Allow);
    assert_eq!(vote(&g, Execute), Decision::AllowWithWarning);
    put(
        &mut g,
        "x.out/causality",
        State::Proven,
        Evidence::Kernel {
            g1_to_g4: true,
            six_kernels: false,
            workload: false,
            numerical: false,
        },
    );
    assert_eq!(vote(&g, Execute), Decision::Allow);
    let report = gate(
        Balanced,
        &g,
        Request {
            action: Train,
            mode: Mode::Researcher,
        },
    );
    assert_eq!(report.decision, Decision::Deny);
    assert_eq!(report.outcomes["x.out/numeric"].decision, Decision::Deny);
    assert_eq!(report.outcomes.len(), g.checks().len());
    put(
        &mut g,
        "x.out/numeric",
        State::EmpiricallyValidated,
        Evidence::Eve {
            workload: true,
            numerical: true,
        },
    );
    assert_eq!(vote(&g, Train), Decision::Allow);
}
#[test]
fn frontier_sign_off_is_specific_to_the_actor() {
    let mut g = sample(Frontier);
    put(&mut g, "x/shape", State::Proven, Evidence::Replay);
    assert_eq!(vote(&g, Train), Decision::Deny);
    put(
        &mut g,
        "x/sign_off",
        State::Unverified,
        Evidence::AgentGrant,
    );
    assert_eq!(vote(&g, Train), Decision::Deny);
    assert_eq!(
        gate(
            Frontier,
            &g,
            Request {
                action: Train,
                mode: Mode::Agent
            }
        )
        .decision,
        Decision::AllowWithWarning
    );
    put(
        &mut g,
        "x/sign_off",
        State::Unverified,
        Evidence::SignedReview,
    );
    assert_eq!(vote(&g, Train), Decision::AllowWithWarning);
}
#[test]
fn named_missing_routes_and_strict_refusal() {
    let mut strict = sample(Strict);
    assert_eq!(vote(&strict, Compile), Decision::Deny);
    put(&mut strict, "x/shape", State::Proven, Evidence::Enumeration);
    assert_eq!(vote(&strict, Compile), Decision::Deny);
    let n = Node::new("u", Kind::Unknown, 1, 1, vec![]);
    let g = obligations(&n, &Contracts::default(), Balanced).unwrap();
    let r = gate(
        Balanced,
        &g,
        Request {
            mode: Mode::Researcher,
            action: Compile,
        },
    );
    assert_eq!(r.decision, Decision::Deny);
    assert!(r.outcomes["u/ContractMissing"].reason.contains("route"));
}

#[test]
fn trust_workload_and_counterevidence() {
    let k = Evidence::Kernel {
        g1_to_g4: true,
        six_kernels: true,
        workload: true,
        numerical: true,
    };
    let mut g = sample(Frontier);
    put(&mut g, "x/shape", State::Proven, k);
    put(
        &mut g,
        "x.out/causality",
        State::ConditionallyProven(
            [
                Condition::NativeEval,
                Condition::CustomAxiom("unchecked".into()),
            ]
            .into(),
        ),
        k,
    );
    assert_eq!(vote(&g, Execute), Decision::AllowWithWarning);
    put(
        &mut g,
        "x.out/causality",
        State::ConditionallyProven([Condition::NativeEval].into()),
        k,
    );
    assert_eq!(vote(&g, Execute), Decision::Allow);
    put(
        &mut g,
        "x.out/causality",
        State::Disproven,
        Evidence::Counterexample,
    );
    assert_eq!(vote(&g, Execute), Decision::AllowWithWarning);
    let mut g = sample(Strict);
    put(&mut g, "x/shape", State::Proven, k);
    put(&mut g, "x.out/causality", State::Proven, k);
    for (workload, numerical) in [(false, true), (true, false)] {
        put(
            &mut g,
            "x.out/numeric",
            State::EmpiricallyValidated,
            Evidence::Eve {
                workload,
                numerical,
            },
        );
        assert_eq!(vote(&g, Train), Decision::Deny);
    }
    put(&mut g, "x.out/numeric", State::Proven, k);
    assert_eq!(vote(&g, Train), Decision::Allow);
}
#[test]
fn wrong_or_weak_evidence_cannot_meet_a_required_floor() {
    let mut g = sample(Strict);
    for kind in [
        Evidence::Kernel {
            g1_to_g4: false,
            six_kernels: true,
            workload: false,
            numerical: false,
        },
        Evidence::Kernel {
            g1_to_g4: true,
            six_kernels: false,
            workload: false,
            numerical: false,
        },
        Evidence::Solver,
        Evidence::External,
        Evidence::Review,
        Evidence::Replay,
    ] {
        put(&mut g, "x/shape", State::Proven, kind);
        assert_eq!(vote(&g, Compile), Decision::Deny);
    }
}

fn kernel(workload: bool, numerical: bool) -> Evidence {
    Evidence::Kernel {
        g1_to_g4: true,
        six_kernels: true,
        workload,
        numerical,
    }
}
fn train() -> Request {
    Request {
        action: Train,
        mode: Mode::Researcher,
    }
}
#[test]
fn numerical_needs_workload_and_receipt_for_status_and_gate() {
    for (workload, numerical) in [(true, false), (false, true), (true, true)] {
        for (kind, state) in [
            (kernel(workload, numerical), State::Proven),
            (
                Evidence::Eve {
                    workload,
                    numerical,
                },
                State::EmpiricallyValidated,
            ),
        ] {
            let mut g = sample(Balanced);
            let id = "x.out/numeric";
            put(&mut g, id, state.clone(), kind);
            let report = gate(Balanced, &g, train());
            let outcome = &report.outcomes[id];
            if workload && numerical {
                assert_eq!(g.status(id), Some(&state));
                assert!(outcome.satisfied);
            } else {
                assert!(matches!(g.status(id), Some(State::Inconclusive(_))));
                assert!(!outcome.satisfied);
                assert!(
                    outcome.reason.contains(if !workload {
                        "workload"
                    } else {
                        "numerical receipt"
                    }),
                    "{}",
                    outcome.reason
                );
            }
        }
    }
}
#[test]
fn attempted_claims_and_unchecked_refutations() {
    use super::super::obligations::Reason;
    let mut g = sample(Balanced);
    let shape = "x/shape";
    let flow = "x.out/causality";
    put(&mut g, shape, State::Proven, Evidence::Solver);
    assert!(matches!(g.status(shape), Some(State::Inconclusive(_))));
    put(&mut g, shape, State::Proven, Evidence::Replay);
    assert_eq!(g.status(shape), Some(&State::Proven));
    put(&mut g, flow, State::Disproven, Evidence::Solver);
    assert_eq!(
        g.status(flow),
        Some(&State::Inconclusive(Reason::UncheckedRefutation))
    );
    put(&mut g, flow, State::Proven, kernel(false, false));
    assert_eq!(g.status(flow), Some(&State::Proven));
    assert_eq!(vote(&g, Execute), Decision::Allow);
    put(&mut g, flow, State::Disproven, Evidence::Counterexample);
    assert_eq!(g.status(flow), Some(&State::Disproven));
    assert_eq!(vote(&g, Execute), Decision::AllowWithWarning);
}
#[test]
fn rejected_axioms_do_not_raise_status() {
    let mut g = sample(Frontier);
    let flow = "x.out/causality";
    let support = State::ConditionallyProven([Condition::NativeEval].into());
    put(
        &mut g,
        flow,
        State::ConditionallyProven(
            [Condition::NativeEval, Condition::CustomAxiom("a".into())].into(),
        ),
        kernel(false, false),
    );
    assert!(matches!(g.status(flow), Some(State::Inconclusive(_))));
    put(&mut g, flow, support.clone(), kernel(false, false));
    assert_eq!(g.status(flow), Some(&support));
}
#[test]
fn inadequate_results_do_not_suppress_dispatch() {
    use super::super::obligations::{Attempt, Schedule, verify};
    let mut g = sample(Strict);
    let shape = "x/shape";
    let number = "x.out/numeric";
    put(&mut g, shape, State::Proven, Evidence::Replay);
    put(&mut g, number, State::Proven, kernel(true, false));
    assert_eq!(vote(&g, Compile), Decision::Deny);
    let proof = Receipt::test(&g, shape, State::Proven, kernel(false, false));
    let numeric = Receipt::test(
        &g,
        number,
        State::EmpiricallyValidated,
        Evidence::Eve {
            workload: true,
            numerical: true,
        },
    );
    let report = verify(&mut g, |id, route, _| match id {
        "x/shape" => {
            assert_eq!(route, Route::Kernel);
            Attempt::Finished(Box::new(proof.clone()))
        }
        "x.out/numeric" => Attempt::Finished(Box::new(numeric.clone())),
        _ => Attempt::Unavailable,
    });
    for id in [shape, number] {
        assert_eq!(report[id], Schedule::Finished);
        assert_eq!(g.checks()[id].receipts().len(), 2);
    }
    assert_eq!(vote(&g, Compile), Decision::Allow);
    let report = verify(&mut g, |_, _, _| Attempt::Unavailable);
    for id in [shape, number] {
        assert_eq!(report[id], Schedule::Retained);
    }
}
#[test]
fn explanations_identify_the_missing_condition() {
    for (id, s, k, expected) in [
        ("x/shape", State::Proven, Evidence::External, "kind"),
        (
            "x/shape",
            State::Proven,
            Evidence::Kernel {
                g1_to_g4: false,
                six_kernels: true,
                workload: false,
                numerical: false,
            },
            "proof checks",
        ),
        (
            "x/shape",
            State::NotApplicable {
                known: false,
                reason: "missing".into(),
            },
            Evidence::Review,
            "exemption",
        ),
        ("x/sign_off", State::Unverified, Evidence::Review, "signed"),
        (
            "x.out/numeric",
            State::Proven,
            kernel(true, false),
            "numerical receipt",
        ),
        (
            "x.out/numeric",
            State::Proven,
            kernel(false, true),
            "workload",
        ),
    ] {
        let mut g = sample(Frontier);
        put(&mut g, id, s, k);
        let report = gate(Frontier, &g, train());
        let reason = &report.outcomes[id].reason;
        assert!(reason.contains(expected), "{reason}");
    }
}
#[test]
fn explanation_checks_the_graph_policy() {
    let mut g = sample(Strict);
    put(&mut g, "x/shape", State::Proven, Evidence::Replay);
    assert!(!explain(Balanced, &g, train(), "x/shape").satisfied);
    assert!(!gate(Balanced, &g, train()).outcomes["x/shape"].satisfied);
    assert_eq!(
        explain(Strict, &g, train(), "missing").decision,
        Decision::Deny
    );
    put(&mut g, "x/shape", State::Proven, kernel(false, false));
    assert!(explain(Strict, &g, train(), "x/shape").satisfied);
    assert_eq!(
        gate(Balanced, &g, train()).outcomes["x/shape"].decision,
        Decision::Deny
    );
}

#[test]
fn a_conflicting_claim_does_not_qualify_for_reuse() {
    use super::super::obligations::{Attempt, Schedule, verify};
    let mut g = sample(Balanced);
    put(&mut g, "x/shape", State::Proven, Evidence::Replay);
    put(
        &mut g,
        "x/shape",
        State::Disproven,
        Evidence::Counterexample,
    );
    assert_eq!(vote(&g, Compile), Decision::Deny);
    assert_eq!(
        verify(&mut g, |_, _, _| Attempt::Unavailable)["x/shape"],
        Schedule::NoRoute
    );
}
#[test]
fn kernel_equivalence_still_needs_the_declared_workload() {
    use super::super::obligations::Rewrite;
    let n = Node::new("x", Kind::Token, 4, 4, vec![])
        .with_rewrites(vec![Rewrite::Insert])
        .unwrap();
    let mut db = Contracts::default();
    let key = db.put_contract(Contract::standard(false)).unwrap();
    db.attach(n.subject(), key).unwrap();
    let mut g = obligations(&n, &db, Balanced).unwrap();
    let id = "x.out/equivalence.insert_identity";
    put(&mut g, id, State::Proven, kernel(false, false));
    assert!(!explain(Balanced, &g, train(), id).satisfied);
    put(&mut g, id, State::Proven, kernel(true, false));
    assert!(explain(Balanced, &g, train(), id).satisfied);
}

#[test]
fn exemptions_cannot_supply_frontier_sign_off() {
    let id = "x/sign_off";
    for (mode, signature) in [
        (Mode::Researcher, Evidence::SignedReview),
        (Mode::Agent, Evidence::AgentGrant),
    ] {
        let request = Request {
            action: Train,
            mode,
        };
        for (known, reason, expected) in [
            (false, "unknown", "Invalid exemption"),
            (true, "  ", "Invalid exemption"),
            (true, "outside scope", "An exemption alone"),
        ] {
            let mut g = sample(Frontier);
            put(&mut g, "x/shape", State::Proven, Evidence::Replay);
            put(
                &mut g,
                "x.out/causality",
                State::Proven,
                kernel(false, false),
            );
            put(&mut g, "x.out/numeric", State::Proven, kernel(true, true));
            put(
                &mut g,
                id,
                State::NotApplicable {
                    known,
                    reason: reason.into(),
                },
                signature,
            );
            let report = gate(Frontier, &g, request);
            let outcome = &report.outcomes[id];
            assert_eq!(report.decision, Decision::Deny);
            assert!(!outcome.satisfied);
            assert!(outcome.reason.starts_with(expected), "{}", outcome.reason);
            put(&mut g, id, State::Unverified, signature);
            assert_eq!(gate(Frontier, &g, request).decision, Decision::Allow);
        }
    }
}

#[test]
fn latest_interruption_explains_the_gate_even_after_replay() {
    use super::super::obligations::{Attempt, reverify, verify};
    let id = "x/shape";
    let n = Node::new("x", Kind::Token, 4, 4, vec![]);
    for (previous, current) in [
        (State::Unverified, Reason::Budget),
        (State::Inconclusive(Reason::Budget), Reason::EngineError),
        (State::Inconclusive(Reason::EngineError), Reason::Budget),
    ] {
        let mut g = sample(Balanced);
        put(&mut g, id, previous, Evidence::Solver);
        verify(&mut g, |key, _, _| {
            if key != id {
                Attempt::Unavailable
            } else if current == Reason::Budget {
                Attempt::Interrupted
            } else {
                Attempt::EngineError
            }
        });
        let replay = reverify(&g, &n).unwrap();
        for graph in [&g, &replay] {
            assert_eq!(graph.status(id), Some(&State::Inconclusive(current)));
            let report = gate(Balanced, graph, train());
            let outcome = &report.outcomes[id];
            assert_eq!(outcome.decision, Decision::Deny);
            assert_eq!(outcome.reason, remedy(current));
        }
    }
}
