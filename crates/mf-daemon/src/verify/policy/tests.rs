use super::super::contracts::{Clause, Contract, Contracts};
use super::super::obligations::{Attempt, Kind, Node, Schedule, obligations, reverify, verify};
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
    let id = "x/shape";
    let n = Node::new("x", Kind::Token, 4, 4, vec![]);
    let proof = (State::Proven, Evidence::Replay);
    let refutation = (State::Disproven, Evidence::Counterexample);
    for order in [[&proof, &refutation], [&refutation, &proof]] {
        let mut g = sample(Balanced);
        for (state, evidence) in order {
            put(&mut g, id, state.clone(), *evidence);
        }
        assert_eq!(vote(&g, Compile), Decision::Deny);
        for (attempt, expected) in [
            (Attempt::Unavailable, Schedule::NoRoute),
            (Attempt::Interrupted, Schedule::Interrupted),
            (Attempt::EngineError, Schedule::EngineError),
        ] {
            assert_eq!(dispatch_one(&mut g, id, attempt), expected);
            let replay = reverify(&g, &n).unwrap();
            for graph in [&g, &replay] {
                assert_eq!(graph.status(id), Some(&State::Disproven));
                let report = gate(
                    Balanced,
                    graph,
                    Request {
                        action: Compile,
                        ..train()
                    },
                );
                assert_eq!(report.decision, Decision::Deny);
                assert_eq!(report.outcomes[id].decision, Decision::Deny);
                assert!(!report.outcomes[id].satisfied);
            }
        }
    }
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

fn dispatch_one(g: &mut ObligationGraph, id: &str, attempt: Attempt) -> Schedule {
    let mut attempt = Some(attempt);
    verify(g, |key, _, _| {
        if key == id {
            attempt.take().expect("one dispatch per check")
        } else {
            Attempt::Unavailable
        }
    })[id]
}

fn interrupt(g: &mut ObligationGraph, id: &str, reason: Reason) {
    let attempt = match reason {
        Reason::Budget => Attempt::Interrupted,
        Reason::EngineError => Attempt::EngineError,
        _ => unreachable!(),
    };
    dispatch_one(g, id, attempt);
}

#[test]
fn latest_interruption_explains_the_gate_even_after_replay() {
    let id = "x/shape";
    let n = Node::new("x", Kind::Token, 4, 4, vec![]);
    for (previous, current) in [
        (State::Unverified, Reason::Budget),
        (
            State::Inconclusive(Reason::InsufficientEvidence),
            Reason::EngineError,
        ),
        (State::Inconclusive(Reason::Budget), Reason::EngineError),
        (State::Inconclusive(Reason::EngineError), Reason::Budget),
    ] {
        let mut g = sample(Balanced);
        put(&mut g, id, previous, Evidence::Solver);
        interrupt(&mut g, id, current);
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

fn check_retry_reason(g: &ObligationGraph, id: &str, mode: Mode, expected: &str) {
    let replay = reverify(g, &Node::new("x", Kind::Token, 4, 4, vec![])).unwrap();
    for graph in [g, &replay] {
        let report = gate(
            graph.preset(),
            graph,
            Request {
                action: Train,
                mode,
            },
        );
        let result = &report.outcomes[id];
        assert_eq!(result.decision, Decision::Deny);
        assert!(!result.satisfied);
        assert_eq!(result.reason, expected);
        assert_ne!(graph.status(id), Some(&State::Unverified));
        assert_eq!(graph.status(id), g.status(id));
    }
}

fn check_missing_consent(g: &ObligationGraph) {
    let id = "x/sign_off";
    check_retry_reason(
        g,
        id,
        Mode::Researcher,
        "Missing signed review. Obtain the researcher's signature.",
    );
    check_retry_reason(
        g,
        id,
        Mode::Agent,
        "Missing agent sign-off. Record the connection grant as agent-made.",
    );
}

#[test]
fn unsigned_receipts_explain_the_missing_actor_even_after_replay() {
    let id = "x/sign_off";
    for reason in [Reason::Budget, Reason::EngineError] {
        let mut g = sample(Frontier);
        put(&mut g, id, State::Inconclusive(reason), Evidence::Review);
        check_missing_consent(&g);
    }
}

#[test]
fn finished_retries_clear_only_outstanding_interruptions() {
    for mode in [Mode::Researcher, Mode::Agent] {
        let unsigned = match mode {
            Mode::Researcher => "Missing signed review. Obtain the researcher's signature.",
            Mode::Agent => "Missing agent sign-off. Record the connection grant as agent-made.",
        };
        for (preset, id, state, evidence, missing) in [
            (
                Frontier,
                "x/sign_off",
                State::Unverified,
                Evidence::Review,
                unsigned,
            ),
            (
                Balanced,
                "x.out/numeric",
                State::Proven,
                kernel(true, false),
                remedy(Reason::MissingNumericalReceipt),
            ),
        ] {
            for order in [
                [Reason::Budget, Reason::EngineError],
                [Reason::EngineError, Reason::Budget],
            ] {
                let mut g = sample(preset);
                let r = Receipt::test(&g, id, state.clone(), evidence);
                for reason in order {
                    interrupt(&mut g, id, reason);
                    check_retry_reason(&g, id, mode, remedy(reason));
                    // The second finish repeats the same receipt.
                    let finished = Attempt::Finished(Box::new(r.clone()));
                    assert_eq!(dispatch_one(&mut g, id, finished), Schedule::Finished);
                    check_retry_reason(&g, id, mode, missing);
                }
            }
        }
    }
}

#[test]
fn finished_numerical_retry_explains_the_missing_receipt() {
    let id = "x.out/numeric";
    for reason in [Reason::Budget, Reason::EngineError] {
        let mut g = sample(Balanced);
        interrupt(&mut g, id, reason);
        put(
            &mut g,
            id,
            State::EmpiricallyValidated,
            Evidence::Eve {
                workload: true,
                numerical: false,
            },
        );
        check_retry_reason(
            &g,
            id,
            Mode::Researcher,
            remedy(Reason::MissingNumericalReceipt),
        );
        assert_eq!(
            g.status(id),
            Some(&State::Inconclusive(Reason::MissingNumericalReceipt))
        );
    }
}

#[test]
fn active_interruption_respects_actor_and_binding() {
    let id = "x/sign_off";
    let mut g = sample(Frontier);
    put(&mut g, id, State::Unverified, Evidence::SignedReview);
    interrupt(&mut g, id, Reason::EngineError);
    check_retry_reason(&g, id, Mode::Agent, remedy(Reason::EngineError));
    let same = reverify(&g, &Node::new("x", Kind::Token, 4, 4, vec![])).unwrap();
    for graph in [&g, &same] {
        assert!(explain(Frontier, graph, train(), id).satisfied);
    }
    let changed = reverify(&g, &Node::new("x", Kind::Token, 5, 5, vec![])).unwrap();
    assert_eq!(changed.status(id), Some(&State::Unverified));
    assert!(!explain(Frontier, &changed, train(), id).satisfied);
}

#[test]
fn unverified_deliveries_cannot_erase_an_interruption() {
    let id = "x/shape";
    for reason in [Reason::Budget, Reason::EngineError] {
        for duplicate in [false, true] {
            for dispatched in [false, true] {
                let mut g = sample(Balanced);
                let r = Receipt::test(&g, id, State::Unverified, Evidence::Solver);
                if duplicate {
                    g.record(id, r.clone()).unwrap();
                    assert_eq!(g.status(id), Some(&State::Unverified));
                    assert!(
                        explain(Balanced, &g, train(), id)
                            .reason
                            .contains("not attempted")
                    );
                }
                interrupt(&mut g, id, reason);
                if dispatched {
                    dispatch_one(&mut g, id, Attempt::Finished(Box::new(r)));
                } else {
                    g.record(id, r).unwrap();
                }
                assert_eq!(g.checks()[id].receipts().len(), 1);
                assert_eq!(g.status(id), Some(&State::Inconclusive(reason)));
                check_retry_reason(&g, id, Mode::Researcher, remedy(reason));
                let changed = reverify(&g, &Node::new("x", Kind::Token, 5, 5, vec![])).unwrap();
                assert_eq!(changed.status(id), Some(&State::Unverified));
            }
        }
    }
}

#[test]
fn redelivery_is_not_a_completed_retry() {
    let id = "x.out/numeric";
    for reason in [Reason::Budget, Reason::EngineError] {
        let mut g = sample(Balanced);
        let r = Receipt::test(&g, id, State::Proven, kernel(true, false));
        g.record(id, r.clone()).unwrap();
        interrupt(&mut g, id, reason);
        g.record(id, r.clone()).unwrap();
        check_retry_reason(&g, id, Mode::Researcher, remedy(reason));
        let retry = Attempt::Finished(Box::new(r));
        assert_eq!(dispatch_one(&mut g, id, retry), Schedule::Finished);
        check_retry_reason(
            &g,
            id,
            Mode::Researcher,
            remedy(Reason::MissingNumericalReceipt),
        );
        assert_eq!(g.checks()[id].receipts().len(), 1);
    }
}

#[test]
fn unverified_cannot_describe_a_completed_assessment() {
    let id = "x.out/numeric";
    for unverified_first in [false, true] {
        let mut g = sample(Balanced);
        let empty = Receipt::test(&g, id, State::Unverified, Evidence::Solver);
        if unverified_first {
            g.record(id, empty.clone()).unwrap();
        }
        put(&mut g, id, State::Proven, kernel(true, false));
        g.record(id, empty).unwrap();
        assert_eq!(
            g.status(id),
            Some(&State::Inconclusive(Reason::MissingNumericalReceipt))
        );
        check_retry_reason(
            &g,
            id,
            Mode::Researcher,
            remedy(Reason::MissingNumericalReceipt),
        );
    }
}

#[test]
fn interruption_receipts_report_only_the_latest_attempt() {
    let id = "x/shape";
    let n = Node::new("x", Kind::Token, 4, 4, vec![]);
    for (previous, current) in [
        (Reason::Budget, Reason::EngineError),
        (Reason::EngineError, Reason::Budget),
    ] {
        for dispatched in [false, true] {
            for dispatched_reason in [None, Some(previous), Some(current)] {
                let mut g = sample(Balanced);
                let old = Receipt::test(&g, id, State::Inconclusive(previous), Evidence::Solver);
                let latest = Receipt::test(&g, id, State::Inconclusive(current), Evidence::Solver);
                g.record(id, old.clone()).unwrap();
                if let Some(reason) = dispatched_reason {
                    interrupt(&mut g, id, reason);
                }
                if dispatched {
                    dispatch_one(&mut g, id, Attempt::Finished(Box::new(latest.clone())));
                } else {
                    g.record(id, latest.clone()).unwrap();
                }
                g.record(id, old.clone()).unwrap();
                let replay = reverify(&g, &n).unwrap();
                for graph in [&g, &replay] {
                    let claim = &graph.checks()[id];
                    assert_eq!(claim.receipts(), &[old.clone(), latest.clone()]);
                    assert_eq!(claim.state(), &State::Inconclusive(current));
                    assert_eq!(claim.interruption(), Some(current));
                    let report = gate(
                        Balanced,
                        graph,
                        Request {
                            action: Compile,
                            ..train()
                        },
                    );
                    assert_eq!(report.decision, Decision::Deny);
                    assert!(!report.outcomes[id].satisfied);
                    assert_eq!(report.outcomes[id].reason, remedy(current));
                }
            }
        }
    }
}

#[test]
fn completed_assessment_replaces_interruption_reports() {
    let id = "x.out/numeric";
    for reason in [Reason::Budget, Reason::EngineError] {
        let mut g = sample(Balanced);
        put(&mut g, id, State::Inconclusive(reason), Evidence::Solver);
        put(&mut g, id, State::Proven, kernel(true, false));
        assert_eq!(g.checks()[id].receipts().len(), 2);
        assert_eq!(g.checks()[id].interruption(), None);
        assert_eq!(
            g.status(id),
            Some(&State::Inconclusive(Reason::MissingNumericalReceipt))
        );
        check_retry_reason(
            &g,
            id,
            Mode::Researcher,
            remedy(Reason::MissingNumericalReceipt),
        );
    }
}

#[test]
fn dispatched_interruption_reports_follow_scheduling_rules() {
    let id = "x/shape";
    for (reason, expected, following) in [
        (
            Reason::Budget,
            Schedule::Interrupted,
            Schedule::NotStartedBudget,
        ),
        (
            Reason::EngineError,
            Schedule::EngineError,
            Schedule::NoRoute,
        ),
    ] {
        let mut g = sample(Balanced);
        let r = Receipt::test(&g, id, State::Inconclusive(reason), Evidence::Solver);
        let report = verify(&mut g, |key, _, _| {
            if key == id {
                Attempt::Finished(Box::new(r.clone()))
            } else {
                Attempt::Unavailable
            }
        });
        assert_eq!(report[id], expected);
        assert_eq!(report["x.out/numeric"], following);
        check_retry_reason(&g, id, Mode::Researcher, remedy(reason));
    }
}

#[test]
fn explicit_consent_review_finishes_even_with_an_interruption_label() {
    let id = "x/sign_off";
    for reason in [Reason::Budget, Reason::EngineError] {
        let mut g = sample(Frontier);
        interrupt(&mut g, id, reason);
        let r = Receipt::test(&g, id, State::Inconclusive(reason), Evidence::Review);
        assert_eq!(
            dispatch_one(&mut g, id, Attempt::Finished(Box::new(r))),
            Schedule::Finished
        );
        assert_eq!(g.checks()[id].interruption(), None);
        check_missing_consent(&g);
    }
}

#[test]
fn sign_off_confirmation_preserves_the_interrupted_dispatch() {
    let id = "x/sign_off";
    let n = Node::new("x", Kind::Token, 4, 4, vec![]);
    for reason in [Reason::Budget, Reason::EngineError] {
        let mut g = sample(Frontier);
        interrupt(&mut g, id, reason);
        let confirmation = Receipt::test(&g, id, State::Inconclusive(reason), Evidence::Review);
        for _ in 0..2 {
            g.record(id, confirmation.clone()).unwrap();
            assert_eq!(g.status(id), Some(&State::Inconclusive(reason)));
            for mode in [Mode::Researcher, Mode::Agent] {
                check_retry_reason(&g, id, mode, remedy(reason));
            }
            let replay = reverify(&g, &n).unwrap();
            for graph in [&g, &replay] {
                assert_eq!(
                    graph.checks()[id].receipts(),
                    std::slice::from_ref(&confirmation)
                );
            }
        }
        // The dispatcher can finish a review with the same receipt content.
        let finished = Attempt::Finished(Box::new(confirmation));
        assert_eq!(dispatch_one(&mut g, id, finished), Schedule::Finished);
        assert_eq!(g.checks()[id].interruption(), None);
        check_missing_consent(&g);
    }
}

#[test]
fn a_class_without_a_check_is_reported() {
    let graph = |preset, leaf: &[Clause], root: &[Clause]| {
        let n = Node::new(
            "r",
            Kind::Residual,
            4,
            4,
            vec![Node::new("x", Kind::Token, 4, 4, vec![])],
        );
        let mut db = Contracts::default();
        for (node, clauses) in [(&n.children()[0], leaf), (&n, root)] {
            let mut c = Contract::default();
            c.clauses.insert(Clause::Shape);
            c.clauses.extend(clauses.iter().cloned());
            let id = db.put_contract(c).unwrap();
            db.attach(node.subject(), id).unwrap();
        }
        let mut g = obligations(&n, &db, preset).unwrap();
        for id in g.checks().keys().cloned().collect::<Vec<_>>() {
            let numeric = g.checks()[&id].class() == Numerical;
            if g.checks()[&id].class() == SignOff {
                put(&mut g, &id, State::Unverified, Evidence::SignedReview);
            } else {
                put(&mut g, &id, State::Proven, kernel(numeric, numeric));
            }
        }
        g
    };
    let flow = Clause::Causality("out".into());
    let number = Clause::Numeric("out".into());
    let every = [flow.clone(), number.clone()];
    // No rewrite was applied, so equivalence asks nothing.
    for preset in [Strict, Balanced, Frontier] {
        let g = graph(preset, &every, &every);
        for action in [Compile, Execute, Train] {
            assert_eq!(vote(&g, action), Decision::Allow);
        }
    }
    // An explicit subset inside the design is supported.
    let subset = graph(Balanced, std::slice::from_ref(&flow), &every);
    assert_eq!(vote(&subset, Train), Decision::Allow);

    // A check of one part does not cover the output of the whole design.
    let missing_number = graph(Balanced, &every, std::slice::from_ref(&flow));
    assert_eq!(vote(&missing_number, Compile), Decision::Allow);
    assert_eq!(vote(&missing_number, Execute), Decision::Allow);
    let report = gate(Balanced, &missing_number, train());
    assert_eq!(report.decision, Decision::Deny);
    let (id, outcome) = report
        .outcomes
        .iter()
        .find(|(_, o)| o.decision == Decision::Deny)
        .unwrap();
    assert!(!missing_number.checks().contains_key(id));
    assert!(outcome.reason.starts_with("MissingRequired"));
    assert!(outcome.reason.contains("Numerical"));
    assert_eq!(
        explain(Balanced, &missing_number, train(), id).reason,
        outcome.reason
    );

    let shape_only = [
        (Strict, Decision::Deny, Decision::Deny),
        (Balanced, Decision::AllowWithWarning, Decision::Deny),
        (
            Frontier,
            Decision::AllowWithWarning,
            Decision::AllowWithWarning,
        ),
    ];
    for (preset, execute, train) in shape_only {
        let g = graph(preset, &[], &[]);
        assert_eq!(vote(&g, Compile), Decision::Allow);
        assert_eq!(vote(&g, Execute), execute);
        assert_eq!(vote(&g, Train), train);
    }
}
