use super::*;

pub(super) fn width5(width: u32) -> Node {
    let token = |id: &str, w| Node::new(id, Kind::Token, w, w, vec![]);
    let a = Node::new(
        "a",
        Kind::Compose,
        4,
        width,
        vec![token("x", 4), token("y", width)],
    );
    Node::new("r", Kind::Compose, 4, 4, vec![a, token("z", 4)])
}

#[test]
fn both_edges_and_all_ten_claims() {
    let g = generate(&width5(5)).unwrap();
    let expected = [
        ("x/shape", Route::Finite, vec![]),
        ("y/shape", Route::Finite, vec![]),
        ("z/shape", Route::Finite, vec![]),
        ("x.out/causality", Route::Kernel, vec!["x/shape"]),
        ("y.out/causality", Route::Kernel, vec!["y/shape"]),
        ("z.out/causality", Route::Kernel, vec!["z/shape"]),
        ("a/edge_width", Route::Finite, vec!["x/shape", "y/shape"]),
        (
            "r/edge_width",
            Route::Finite,
            vec!["a/edge_width", "z/shape"],
        ),
        (
            "a.out/flow_class_compose",
            Route::Kernel,
            vec!["a/edge_width", "x.out/causality", "y.out/causality"],
        ),
        (
            "r.out/flow_class_compose",
            Route::Kernel,
            vec![
                "r/edge_width",
                "a.out/flow_class_compose",
                "z.out/causality",
            ],
        ),
    ];
    assert_eq!(g.checks.len(), expected.len());
    for (id, route, deps) in expected {
        let check = &g.checks[id];
        assert_eq!(check.route, route);
        assert_eq!(check.deps, deps);
    }
    assert_eq!(g.checks["a/edge_width"].edge, Some((4, 5)));
    assert_eq!(g.checks["r/edge_width"].edge, Some((5, 4)));
}

fn tree(lines: &mut std::str::Lines<'_>, db: &mut Contracts) -> Node {
    let fields: Vec<_> = lines.next().unwrap().split_whitespace().collect();
    let ["N", id, name, input, output, args, clauses, rewrites, count] = fields[..] else {
        panic!()
    };
    let nums = || {
        args.split(',')
            .map(|n| n.parse::<u32>().unwrap())
            .collect::<Vec<_>>()
    };
    let kind = match name {
        "token" => Kind::Token,
        "reverse" => Kind::Reverse,
        "compose" => Kind::Compose,
        "unknown" => Kind::Unknown,
        "cond" => Kind::Cond,
        "region" => Kind::Region,
        "residual" => Kind::Residual,
        "width" => Kind::Width { factor: nums()[0] },
        "call" => Kind::Call {
            partial: args == "True",
        },
        "scan" => {
            let v = nums();
            Kind::Scan {
                steps: v[0],
                width: v[1],
                start: v[2],
            }
        }
        _ => panic!(),
    };
    let children = (0..count.parse::<usize>().unwrap())
        .map(|_| tree(lines, db))
        .collect();
    let mut n = Node::new(
        id,
        kind,
        input.parse().unwrap(),
        output.parse().unwrap(),
        children,
    );
    for r in rewrites.split(',').filter(|r| *r != "-") {
        n.rewrites.push(match r {
            "identity_elision" => Rewrite::Elide,
            "insert_identity" => Rewrite::Insert,
            _ => panic!(),
        });
    }
    if clauses != "-" {
        let mut c = Contract::default();
        for clause in clauses.split(',') {
            let (k, p) = clause.split_once(':').unwrap();
            c.clauses.insert(match k {
                "shape" => Clause::Shape,
                "carry" => Clause::Carry(p.into()),
                "reset" => Clause::Reset(p.into()),
                "causality" => Clause::Causality(p.into()),
                "gradient" => Clause::Gradient(p.into()),
                "cost" => Clause::Cost(p.into()),
                "numeric" => Clause::Numeric(p.into()),
                _ => panic!(),
            });
        }
        let key = db.put_contract(c).unwrap();
        db.attach(n.subject(), key).unwrap();
    }
    n
}
#[test]
fn enumerated_designs() {
    for case in include_str!("designs.txt").split("case ").skip(1) {
        let mut lines = case.lines();
        let seed = lines.next().unwrap();
        let mut db = Contracts::default();
        let root = tree(&mut lines, &mut db);
        let g = obligations(&root, &db, Preset::Balanced).unwrap();
        let mut expected = BTreeMap::new();
        for line in lines {
            let (id, rest) = line.split_once(' ').unwrap();
            assert!(expected.insert(id, rest).is_none());
        }
        for (id, o) in g.checks() {
            let mut deps = o.deps.clone();
            deps.sort();
            let route = match o.route {
                Route::Finite => "finite_evaluator",
                Route::Kernel => "kernel_proof",
                Route::Solver => "solver",
                Route::Numbers => "number_checker",
                Route::Person => "person",
                Route::Unresolved => "unresolved",
            };
            let state = if o.failed_rule() {
                "Inconclusive(SufficientConditionFailed)"
            } else {
                "-"
            };
            let detail = format!(
                "{} {} {} {} {}",
                route,
                o.baseline.unwrap_or("-"),
                o.diagnostic.unwrap_or("-"),
                state,
                if deps.is_empty() {
                    "-".into()
                } else {
                    deps.join(",")
                }
            );
            assert_eq!(
                expected.remove(id.as_str()),
                Some(detail.as_str()),
                "case {seed}, {id}"
            );
        }
        assert!(expected.is_empty(), "{seed}: {expected:?}");
    }
}
#[test]
fn read_ordered_design_and_decline_ambiguity() {
    use mf_air::{AirBuilder, Arena, Op, Type};
    for count in [1, 2] {
        let mut b = AirBuilder::new();
        let x = b.op(Op::builtin("const", Type::f32([]), 0), &[]);
        let r = b.region(&[], &vec![x; count]);
        let mut arena = Arena::default();
        let root = arena.intern(&b, r).unwrap();
        let n = from_air(&arena.read(root).unwrap()).unwrap();
        assert_eq!(n.subject(), Subject::Air(b.ordered(r).unwrap()));
        assert_eq!(
            n.kind,
            if count == 1 {
                Kind::Region
            } else {
                Kind::Unknown
            }
        );
        if count == 2 {
            assert!(
                generate(&n)
                    .unwrap()
                    .checks
                    .contains_key(&format!("{}/ContractMissing", n.id))
            );
        }
    }
}

#[test]
fn bad_selectors_are_independent_and_subset_is_intentional() {
    let n = Node::new(
        "s",
        Kind::Scan {
            steps: 3,
            width: 4,
            start: 0,
        },
        4,
        4,
        vec![Node::new("b", Kind::Token, 4, 4, vec![])],
    );
    let mut db = Contracts::default();
    let mut c = Contract::standard(true);
    c.clauses.remove(&Clause::Causality("state".into()));
    for p in ["out", "cache", "*"] {
        c.clauses.insert(Clause::Numeric(p.into()));
    }
    let k = db.put_contract(c).unwrap();
    db.attach(n.subject(), k).unwrap();
    let g = obligations(&n, &db, Preset::Balanced).unwrap();
    assert_eq!(g.checks["s.cache/numeric"].diagnostic, Some("MissingPort"));
    assert_eq!(g.checks["s.*/numeric"].diagnostic, Some("AmbiguousPort"));
    assert_eq!(g.checks["s.out/numeric"].route, Route::Numbers);
    assert!(!g.checks.contains_key("s.state/causality"));
    assert!(g.checks["s.out/causality"].failed_rule());
    assert_eq!(g.checks["s.out/whole_causality"].route, Route::Unresolved);
}

#[test]
fn only_dependent_keys_change() {
    let before = generate(&width5(5)).unwrap();
    let after = reverify(&before, &width5(4)).unwrap();
    let stale: BTreeSet<_> = before
        .checks
        .keys()
        .filter(|id| before.key(id) != after.key(id))
        .map(String::as_str)
        .collect();
    let mut expected = BTreeSet::from(["y/shape"]);
    loop {
        let old = expected.len();
        for (name, o) in before.checks() {
            if o.deps.iter().any(|d| expected.contains(d.as_str())) {
                expected.insert(name.as_str());
            }
        }
        if expected.len() == old {
            break;
        }
    }
    assert_eq!(stale, expected);
    let mut swapped = width5(4);
    swapped.children[0].children.swap(0, 1);
    let other = reverify(&after, &swapped).unwrap();
    assert_ne!(after.key("a/edge_width"), other.key("a/edge_width"));
    assert_ne!(after.key("x/shape"), other.key("x/shape"));
    assert_eq!(after.key("z/shape"), other.key("z/shape"));
    assert_ne!(after.key("x/shape"), after.key("x.out/causality"));
}

#[test]
fn strength_and_conjunction_are_separate() {
    use State::{
        ConditionallyProven, Disproven, EmpiricallyValidated, Inconclusive, NotApplicable, Proven,
        Unverified,
    };
    let a = ConditionallyProven([Condition::NativeEval].into());
    let b = ConditionallyProven([Condition::Solver].into());
    let both = ConditionallyProven([Condition::Solver, Condition::NativeEval].into());
    assert!(a.dominates(&both));
    assert!(!a.dominates(&b));
    assert!(Proven.dominates(&a));
    assert!(a.dominates(&EmpiricallyValidated));
    assert!(EmpiricallyValidated.dominates(&Inconclusive(Reason::Budget)));
    assert!(Inconclusive(Reason::Budget).dominates(&Unverified));
    assert_eq!(conjunction(&[&a, &b]).state, both);
    let result = conjunction(&[&a, &b, &Unverified]);
    assert_eq!(result.state, Unverified);
    assert_eq!(result.conditions.len(), 2);
    assert_eq!(
        conjunction(&[&Unverified, &Disproven, &Proven]).state,
        Disproven
    );
    assert_eq!(conjunction(&[]).state, Unverified);
    let na = NotApplicable {
        known: true,
        reason: "no reachable site".into(),
    };
    assert_eq!(conjunction(&[&na]).state, Unverified);
    assert_eq!(conjunction(&[&na, &Proven]).state, Proven);
    for bad in [
        NotApplicable {
            known: false,
            reason: "missing".into(),
        },
        NotApplicable {
            known: true,
            reason: "".into(),
        },
    ] {
        assert_eq!(
            conjunction(&[&bad, &Proven]).state,
            Inconclusive(Reason::UnjustifiedNotApplicable)
        );
    }
}
#[test]
fn failed_flow_is_only_inconclusive() {
    let mut n = width5(4);
    n.children[1].kind = Kind::Reverse;
    let g = generate(&n).unwrap();
    assert_eq!(
        g.status("r.out/flow_class_compose"),
        Some(&State::Inconclusive(Reason::SufficientConditionFailed))
    );
    assert_eq!(g.status("r.out/whole_causality"), Some(&State::Unverified));
    assert_eq!(g.status("absent"), None);
}

#[test]
fn budget_preserves_results_and_stops_dispatch() {
    let mut g = generate(&width5(4)).unwrap();
    let done = Receipt::test(&g, "x/shape", State::Proven, Evidence::Replay);
    let mut calls = vec![];
    let report = verify(&mut g, |id, _, _| {
        calls.push(id.to_owned());
        match id {
            "x/shape" => Attempt::Finished(Box::new(done.clone())),
            "x.out/causality" => Attempt::EngineError,
            "y/shape" => Attempt::Interrupted,
            _ => panic!("dispatched after exhaustion"),
        }
    });
    assert_eq!(calls.len(), 3);
    assert_eq!(g.status("x/shape"), Some(&State::Proven));
    assert_eq!(
        g.status("x.out/causality"),
        Some(&State::Inconclusive(Reason::EngineError))
    );
    assert_eq!(
        g.status("y/shape"),
        Some(&State::Inconclusive(Reason::Budget))
    );
    assert_eq!(g.status("z/shape"), Some(&State::Unverified));
    assert_eq!(report["z/shape"], Schedule::NotStartedBudget);
    let next = reverify(&g, &width5(4)).unwrap();
    assert_eq!(next.status("y/shape"), g.status("y/shape"));
    verify(&mut g, |_, _, _| Attempt::Exhausted);
    assert_eq!(g.status("x/shape"), Some(&State::Proven));
    assert_eq!(
        g.status("y/shape"),
        Some(&State::Inconclusive(Reason::Budget))
    );
}
#[test]
fn no_engine_is_not_an_attempt() {
    let mut g = generate(&width5(4)).unwrap();
    let report = verify(&mut g, |_, _, _| Attempt::Unavailable);
    assert!(report.values().all(|s| *s == Schedule::NoRoute));
    assert!(
        g.checks
            .keys()
            .all(|id| g.status(id) == Some(&State::Unverified))
    );
}

#[test]
fn a_positive_receipt_needs_true_local_premises() {
    let mut g = generate(&width5(5)).unwrap();
    for id in [
        "a/edge_width",
        "r/edge_width",
        "a.out/flow_class_compose",
        "r.out/flow_class_compose",
    ] {
        let r = Receipt::test(&g, id, State::Proven, Evidence::Enumeration);
        assert!(g.record(id, r).is_err(), "{id}");
    }
    let n = Node::new("n", Kind::Token, 5, 5, vec![]);
    let mut db = Contracts::default();
    let mut c = Contract::standard(false);
    c.domain = (1, 4);
    let id = db.put_contract(c).unwrap();
    db.attach(n.subject(), id).unwrap();
    let mut g = obligations(&n, &db, Preset::Balanced).unwrap();
    let r = Receipt::test(&g, "n/shape", State::Proven, Evidence::Replay);
    assert!(g.record("n/shape", r).is_err());
}

#[test]
fn changed_parent_control_rebinds_its_child() {
    let mut n = width5(4);
    let before = generate(&n).unwrap();
    n.kind = Kind::Cond;
    let after = generate(&n).unwrap();
    assert_ne!(before.key("z/shape"), after.key("z/shape"));
}

#[test]
fn receipts_do_not_turn_solver_answers_or_validation_into_proof() {
    for evidence in [
        Evidence::Solver,
        Evidence::Review,
        Evidence::External,
        Evidence::Eve {
            workload: true,
            numerical: true,
        },
    ] {
        let mut g = generate(&width5(4)).unwrap();
        let r = Receipt::test(&g, "x/shape", State::Proven, evidence);
        g.record("x/shape", r).unwrap();
        assert_ne!(g.status("x/shape"), Some(&State::Proven));
    }
}
#[test]
fn incomparable_support_is_independent_of_delivery_order() {
    let mut states = vec![];
    for order in [
        [Condition::NativeEval, Condition::Solver],
        [Condition::Solver, Condition::NativeEval],
    ] {
        let mut g = generate(&width5(4)).unwrap();
        for cond in order {
            let r = Receipt::test(
                &g,
                "x.out/causality",
                State::ConditionallyProven([cond].into()),
                Evidence::Kernel {
                    g1_to_g4: true,
                    six_kernels: false,
                    workload: false,
                    numerical: false,
                },
            );
            g.record("x.out/causality", r).unwrap();
        }
        states.push(g.status("x.out/causality").unwrap().clone());
    }
    assert_eq!(states[0], states[1]);
}

fn nested(depth: usize) -> Node {
    (0..depth).fold(Node::new("leaf", Kind::Token, 1, 1, vec![]), |body, i| {
        Node::new(&format!("r{i}"), Kind::Region, 1, 1, vec![body])
    })
}
#[test]
fn nesting_limit_and_cleanup() {
    const CHILD: &str = "MF_TREE_DROP_TEST";
    if let Ok(operation) = std::env::var(CHILD) {
        let n = nested(32766);
        assert_eq!(
            obligations(&n, &Contracts::default(), Preset::Balanced).unwrap_err(),
            "Reduce design nesting"
        );
        match operation.as_str() {
            "clone" => {
                let copy = n.clone();
                let mut current = &copy;
                for i in (0..32766).rev() {
                    assert_eq!(current.id(), format!("r{i}"));
                    current = &current.children()[0];
                }
                assert_eq!(current.id(), "leaf");
            }
            "debug" => assert!(format!("{n:?}").contains(n.id())),
            _ => unreachable!(),
        }
        drop(n);
        return;
    }
    assert!(generate(&nested(128)).is_ok());
    assert!(generate(&nested(129)).is_err());
    let tree = width5(4).with_rewrites(vec![Rewrite::Insert]).unwrap();
    assert_eq!(tree.subject(), tree.clone().subject());
    assert_eq!(tree.clone().rewrites(), [Rewrite::Insert]);
    let statuses = ["clone", "debug"].map(|op| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .env(CHILD, op)
            .args([
                "--exact",
                "mf_verify::obligations::tests::nesting_limit_and_cleanup",
            ])
            .status()
            .unwrap()
    });
    assert!(statuses.iter().all(|s| s.success()), "{statuses:?}");
}

fn with_contract(n: &Node, c: Contract) -> ObligationGraph {
    let mut db = Contracts::default();
    let key = db.put_contract(c).unwrap();
    db.attach(n.subject(), key).unwrap();
    for child in &n.children {
        let key = db.put_contract(Contract::standard(false)).unwrap();
        db.attach(child.subject(), key).unwrap();
    }
    obligations(n, &db, Preset::Balanced).unwrap()
}
fn scan(steps: u32, width: u32, start: u32) -> Node {
    Node::new(
        "s",
        Kind::Scan {
            steps,
            width,
            start,
        },
        4,
        4,
        vec![Node::new("b", Kind::Token, 4, 4, vec![])],
    )
}
#[test]
fn independent_state_selectors() {
    for bad in ["cache", "zcache"] {
        let mut c = Contract::standard(true);
        c.clauses.insert(Clause::Carry(bad.into()));
        c.clauses.insert(Clause::Reset(bad.into()));
        let mut g = with_contract(&scan(3, 4, 0), c);
        assert_eq!(
            g.checks["s.state/carry"].deps,
            ["s/shape", "s/termination_step"]
        );
        assert_eq!(g.checks["s.state/reset"].deps, ["s.state/carry"]);
        for name in ["carry", "reset"] {
            let invalid = &g.checks[&format!("s.{bad}/{name}")];
            assert_eq!(invalid.route, Route::Unresolved);
            assert_eq!(invalid.diagnostic, Some("MissingPort"));
            assert_eq!(invalid.deps, ["s/shape", "s/termination_step"]);
        }
        assert!(
            g.checks["s.out/causality"]
                .deps
                .iter()
                .all(|x| !x.contains(bad))
        );
        let id = "s.state/carry";
        let r = Receipt::test(
            &g,
            id,
            State::Proven,
            Evidence::Kernel {
                g1_to_g4: true,
                six_kernels: false,
                workload: false,
                numerical: false,
            },
        );
        g.record(id, r).unwrap();
        assert_eq!(g.status(id), Some(&State::Proven));
    }
    let mut c = Contract::standard(true);
    for i in 0..1024 {
        c.clauses.insert(Clause::Carry(format!("extra{i}")));
    }
    let g = with_contract(&scan(3, 4, 0), c);
    assert_eq!(
        g.checks
            .values()
            .filter(|o| o.diagnostic == Some("MissingPort"))
            .count(),
        1024
    );
    for (id, o) in g.checks() {
        if id.ends_with("/carry") {
            assert_eq!(o.deps.len(), 2);
        }
    }
}
#[test]
fn alias_selectors_share_the_exact_claim() {
    let mut c = Contract::standard(false);
    c.clauses.insert(Clause::Causality("*".into()));
    let g = with_contract(&Node::new("x", Kind::Token, 4, 4, vec![]), c);
    assert_eq!(g.checks.len(), 2);
    assert_eq!(g.checks["x.out/causality"].deps, ["x/shape"]);
    assert_eq!(g.checks["x.out/causality"].selectors(), ["*", "out"]);
}
#[test]
fn check_concrete_signatures_before_credit() {
    for (n, id, valid) in [
        (scan(1, 4, 0), "s/shape", true),
        (scan(1, 5, 0), "s/shape", false),
        (scan(1, 4, 1), "s/shape", false),
        (scan(0, 4, 0), "s/shape", false),
        (
            Node::new("x", Kind::Width { factor: 2 }, 4, 4, vec![]),
            "x/tile_divisibility",
            true,
        ),
        (
            Node::new("x", Kind::Width { factor: 2 }, 4, 5, vec![]),
            "x/tile_divisibility",
            false,
        ),
    ] {
        let mut g = generate(&n).unwrap();
        let result = g.record(
            id,
            Receipt::test(&g, id, State::Proven, Evidence::Enumeration),
        );
        assert_eq!(result.is_ok(), valid, "{:?}", n.kind);
        assert_eq!(
            g.status(id),
            Some(if valid {
                &State::Proven
            } else {
                &State::Unverified
            })
        );
    }
}
#[test]
fn missing_template_or_shape_cannot_earn_credit() {
    let mut c = Contract::standard(false);
    let token = Node::new("x", Kind::Token, 4, 4, vec![]);
    let known = with_contract(&token, c.clone());
    assert!(known.checks.contains_key("x/shape"));
    let unknown = with_contract(&Node::new("x", Kind::Unknown, 4, 4, vec![]), c.clone());
    assert_eq!(
        unknown.checks.keys().collect::<Vec<_>>(),
        ["x/ContractMissing"]
    );
    c.clauses.remove(&Clause::Shape);
    let mut missing = with_contract(&token, c);
    assert_eq!(missing.checks["x/ContractMissing"].route, Route::Unresolved);
    let r = Receipt::test(
        &missing,
        "x/ContractMissing",
        State::Proven,
        Evidence::Replay,
    );
    assert!(missing.record("x/ContractMissing", r).is_err());
    assert_eq!(
        missing.status("x/ContractMissing"),
        Some(&State::Unverified)
    );
}

#[test]
fn generated_failure_is_not_an_engine_result() {
    let root = Node::new("x", Kind::Token, 4, 4, vec![]);
    for proof_first in [false, true] {
        let mut g = generate(&root).unwrap();
        let id = "x/shape";
        let proof = Receipt::test(&g, id, State::Proven, Evidence::Replay);
        if proof_first {
            g.record(id, proof.clone()).unwrap();
        }
        let wrong = Receipt::test(
            &g,
            id,
            State::Inconclusive(Reason::SufficientConditionFailed),
            Evidence::Solver,
        );
        assert!(g.record(id, wrong).is_err());
        if !proof_first {
            g.record(id, proof).unwrap();
        }
        assert!(!g.checks[id].failed_rule());
        assert_eq!(
            reverify(&g, &root).unwrap().status(id),
            Some(&State::Proven)
        );
    }
}
#[test]
fn reverify_preserves_latest_interruption() {
    let root = Node::new("x", Kind::Token, 4, 4, vec![]);
    let mut g = generate(&root).unwrap();
    let id = "x/shape";
    let r = Receipt::test(
        &g,
        id,
        State::Inconclusive(Reason::Budget),
        Evidence::Solver,
    );
    g.record(id, r).unwrap();
    verify(&mut g, |_, _, _| Attempt::EngineError);
    assert_eq!(
        g.status(id),
        Some(&State::Inconclusive(Reason::EngineError))
    );
    let next = reverify(&g, &root).unwrap();
    assert_eq!(next.status(id), g.status(id));
}
#[test]
fn executable_claims_rebind_every_input() {
    let n = Node::new("x", Kind::Token, 4, 4, vec![])
        .with_rewrites(vec![Rewrite::Insert])
        .unwrap();
    let mut db = Contracts::default();
    let mut c = Contract::standard(false);
    c.clauses.insert(Clause::Numeric("out".into()));
    let key = db.put_contract(c).unwrap();
    db.attach(n.subject(), key).unwrap();
    let mut g = obligations(&n, &db, Preset::Frontier).unwrap();
    let claims = [
        "x.out/numeric",
        "x.out/equivalence.insert_identity",
        "x/sign_off",
    ];
    for id in claims {
        let r = if id == "x/sign_off" {
            Receipt::test(&g, id, State::Unverified, Evidence::SignedReview)
        } else {
            Receipt::test(
                &g,
                id,
                State::EmpiricallyValidated,
                Evidence::Eve {
                    workload: true,
                    numerical: true,
                },
            )
        };
        g.record(id, r).unwrap();
    }
    let same = reverify(&g, &n).unwrap();
    for id in claims {
        assert_eq!(same.checks[id].receipts().len(), 1);
    }
    let x = ObjectType::BLOB.id_of(b"new/1");
    let base = Scope::default();
    for scope in [
        Scope {
            executable: x,
            ..base
        },
        Scope {
            workload: x,
            ..base
        },
        Scope {
            reference: x,
            ..base
        },
        Scope { oracle: x, ..base },
    ] {
        let next = g.rebind(&n, &db, Preset::Frontier, scope).unwrap();
        for id in claims {
            assert!(next.checks[id].receipts().is_empty());
            assert_eq!(next.status(id), Some(&State::Unverified));
        }
        assert_eq!(next.binding("x/shape"), g.binding("x/shape"));
    }
}

#[test]
fn only_causality_consumers_reach_the_fallback() {
    let reverse = Node::new("r", Kind::Reverse, 4, 4, vec![]);
    let n = Node::new("x", Kind::Region, 4, 4, vec![reverse]);
    for selectors in [&["*"][..], &["out"], &["*", "out"]] {
        let mut c = Contract::standard(false);
        c.clauses.remove(&Clause::Causality("out".into()));
        for &port in selectors {
            c.clauses.insert(Clause::Causality(port.into()));
        }
        for port in ["*", "out"] {
            c.clauses.insert(Clause::Numeric(port.into()));
            c.clauses.insert(Clause::Cost(port.into()));
            c.clauses.insert(Clause::Gradient(port.into()));
        }
        let g = with_contract(&n, c);
        assert!(g.checks["x.out/causality"].failed_rule());
        for name in ["causality", "whole_causality"] {
            assert_eq!(g.checks[&format!("x.out/{name}")].selectors(), selectors);
        }
        for name in ["numeric", "cost", "gradient"] {
            assert_eq!(g.checks[&format!("x.out/{name}")].selectors(), ["*", "out"]);
        }
    }
}
