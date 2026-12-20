use super::*;
use forge_decision::{continuous as c, wire::Value as V};

fn raw(word: f64) -> V {
    V::List(vec![
        V::Text("float64".into()),
        V::List(vec![]),
        V::Bytes(word.to_le_bytes().into()),
    ])
}

fn row(reference: f64, candidate: f64) -> V {
    V::List(vec![
        V::Text("x".into()),
        V::Text("float64".into()),
        V::Text("float64".into()),
        V::List(vec![]),
        V::Bool(false),
        raw(reference),
        raw(candidate),
        V::Null,
        V::Null,
    ])
}

#[test]
fn exact_threshold_and_witness() {
    let a = 1.5_f64;
    for (candidate, expected) in [
        (a.next_down(), "EmpiricallyValidated"),
        (a, "EmpiricallyValidated"),
        (a.next_up(), "Disproven"),
    ] {
        let observation = row(1., candidate);
        let norms = c::validate(&observation).unwrap().norms();
        assert_eq!(accuracy(&norms, "RelativeL2", 0.5, true).status, expected);
        if candidate > a {
            assert_eq!(
                accuracy(&norms, "RelativeL2", 0.5, false).reason,
                "WitnessNotReplayed"
            );
        }
    }
}

#[test]
fn raw_and_finite_views_differ() {
    let observation = row(0., -0.);
    let active = c::validate(&observation).unwrap();
    assert!(!active.exact(&raw(0.)));
    assert!(active.exact(&raw(-0.)));
    assert_eq!(
        accuracy(&active.norms(), "RelativeL2", 0., true).reason,
        "TargetUndefined"
    );
    assert_eq!(
        accuracy(&active.norms(), "AbsoluteL2", 0., true).status,
        "EmpiricallyValidated"
    );
    let tiny = f64::from_bits(1);
    let n = c::validate(&row(tiny, 2. * tiny)).unwrap().norms();
    assert_eq!(
        accuracy(&n, "AbsoluteL2", tiny, true).status,
        "EmpiricallyValidated"
    );
    assert_eq!(accuracy(&n, "AbsoluteL2", 0., true).status, "Disproven");
}

#[test]
fn failure_survives_a_missing_requirement_and_members_keep_order() {
    let key = gate::Key {
        pi: "v".into(),
        s: "s".into(),
        w: "w".into(),
    };
    let req = |o: &str| gate::Request {
        key: key.clone(),
        o: o.into(),
        check: "tokens".into(),
        scopes: vec!["exact".into()],
        group: vec![],
        committed: None,
    };
    let required = Requirements {
        items: vec![req("x"), req("y")],
        outputs: vec![
            ("x".into(), "discrete".into()),
            ("y".into(), "discrete".into()),
        ],
    };
    let r = NumericReceipt(
        gate::Receipt {
            key,
            o: "x".into(),
            check: "tokens".into(),
            current: None,
            status: "Fail".into(),
            reason: "exact".into(),
            scope: "exact".into(),
            witness_ref: "replayed".into(),
            record: Some(("shared".into(), vec![])),
            binding: None,
        },
        Details::default(),
    );
    let rs = [r.clone(), r];
    let decision = consume(&rs, &required);
    assert_eq!(decision.status(), "Fail");
    assert_eq!(
        decision.requirements()[1].reason(),
        "MissingRequiredEvidence"
    );
    assert_eq!(decision.requirements()[0].members().count(), 2);
    assert_eq!(
        decision.requirements()[0]
            .members()
            .next()
            .unwrap()
            .witness(),
        Some("replayed")
    );
    assert_eq!(consume(&[], &required).status(), "Unknown");
}
