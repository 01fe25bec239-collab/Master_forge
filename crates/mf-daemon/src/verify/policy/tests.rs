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
