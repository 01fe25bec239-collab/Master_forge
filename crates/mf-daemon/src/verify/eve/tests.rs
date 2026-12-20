use super::*;
use mf_check::{Check, Metric, Run, Tensor};

fn output(name: &str) -> Continuous {
    Continuous {
        name: name.into(),
        reference_dtype: "float64".into(),
        candidate_dtype: "float64".into(),
        shape: vec![1],
        expect_nonfinite: false,
        bound_id: None,
        checks: vec![Check::rational_accuracy_target(
            Metric::AbsoluteL2,
            1,
            32768,
            "unit",
        )],
    }
}
fn fixture() -> (Plan, Finished, Finished, Published) {
    let run = Run {
        subject: "fast".into(),
        reference: "slow".into(),
        workload: "trace".into(),
        attempt: 3,
        epoch: 4,
        seeds: vec![9],
        input: "vector".into(),
        carry: "zero".into(),
        provenance: "synthetic".into(),
        evaluator: "check".into(),
    };
    let work = Workload {
        id: "trace".into(),
        ..Default::default()
    };
    let context = Context {
        run: run.clone(),
        evidence: vec![],
    };
    let key = Key { case: 0, repeat: 0 };
    let outputs = vec![output("out.0"), output("state.h")];
    let obs = |name: &str, value: f64| {
        Observation::native(
            run.clone(),
            name,
            Tensor::new("float64", vec![1], value.to_le_bytes().to_vec()),
        )
    };
    let values = vec![obs("out.0", 1.), obs("state.h", 2.)];
    let plan = Plan::new(
        "absolute",
        1,
        outputs,
        vec![Case { key, context, work }],
        Some(1),
        Some(9),
        Some(1),
    )
    .unwrap();
    let case = &plan.cases[&key];
    let trusted =
        mf_check::check(&values, &values, &plan.policy, &case.work, &case.context).unwrap();
    let published = Published::from_checked(key, &trusted);
    let side = |name: &str| Finished {
        end: End::Complete,
        program: name.into(),
        captures: vec![Capture {
            key,
            values: values.clone(),
        }],
    };
    (plan, side("fast"), side("slow"), published)
}
#[test]
fn full_group_from_named_inputs() {
    let (p, mut c, r, commit) = fixture();
    c.captures[0].values.reverse();
    let report = probe(c, r, &p, &[commit]).unwrap();
    assert_eq!(report.cases.len(), 1);
    assert!(report.missing.is_empty());
    assert!(report.first_difference.is_none());
    let g = report.cases.values().next().unwrap();
    assert_eq!(mf_check::consume(g, g.required()).status(), "Pass");
}
#[test]
fn refuse_forged_group() {
    let (p, mut c, r, commit) = fixture();
    c.captures[0].values[1].data = mf_check::Data::Native {
        tensor: Tensor::new("float64", vec![1], 3f64.to_le_bytes().to_vec()),
        mask: None,
    };
    assert_eq!(probe(c, r, &p, &[commit]).unwrap_err(), Fault::ForgedGroup);
}
#[test]
fn omitted_and_repeated_member() {
    let (p, mut c, r, commit) = fixture();
    c.captures.clear();
    let report = probe(c, r, &p, &[commit]).unwrap();
    assert_eq!(report.missing.len(), 1);
    assert!(report.cases.is_empty());
    let (p, mut c, r, commit) = fixture();
    c.captures.push(c.captures[0].clone());
    assert_eq!(
        probe(c, r, &p, &[commit]).unwrap_err(),
        Fault::RepeatedMember
    );
    let (p, mut c, r, commit) = fixture();
    let twice = c.captures[0].values[0].clone();
    c.captures[0].values.push(twice);
    assert_eq!(
        probe(c, r, &p, &[commit]).unwrap_err(),
        Fault::RepeatedMember
    );
}
#[test]
fn metadata_required() {
    for (v, s, n) in [
        (None, Some(9), Some(1)),
        (Some(1), None, Some(1)),
        (Some(1), Some(9), None),
    ] {
        let (p, _, _, _) = fixture();
        assert!(matches!(
            Plan::new(
                "test",
                1,
                vec![output("out.0")],
                p.cases.into_values().collect(),
                v,
                s,
                n
            ),
            Err(Fault::Metadata)
        ));
    }
}

#[test]
fn terminal_failure_and_missing_state_are_distinct() {
    for reason in [
        End::Crash,
        End::Timeout,
        End::NoFinal,
        End::Stopped,
        End::Refused("Budget".into()),
    ] {
        let (p, mut c, r, commit) = fixture();
        c.end = reason.clone();
        assert_eq!(
            probe(c, r, &p, &[commit]).unwrap_err(),
            Fault::Terminal(Side::Candidate, reason)
        );
    }
    let (p, c, mut r, commit) = fixture();
    r.end = End::Crash;
    assert_eq!(
        probe(c, r, &p, &[commit]).unwrap_err(),
        Fault::Terminal(Side::Reference, End::Crash)
    );
    let (p, mut c, r, commit) = fixture();
    c.captures[0].values.pop();
    assert_eq!(
        probe(c, r, &p, &[commit]).unwrap_err(),
        Fault::MissingOutput("state.h".into())
    );
}

#[test]
fn stale_capture_and_first_difference() {
    let (p, mut c, r, commit) = fixture();
    c.captures[0].values[0].run.epoch += 1;
    assert_eq!(probe(c, r, &p, &[commit]).unwrap_err(), Fault::ForgedGroup);
    let (p, mut c, r, _) = fixture();
    c.captures[0].values[0].data = mf_check::Data::Native {
        tensor: Tensor::new("float64", vec![1], f64::INFINITY.to_le_bytes().to_vec()),
        mask: None,
    };
    let key = c.captures[0].key;
    let case = &p.cases[&key];
    let checked = mf_check::check(
        &r.captures[0].values,
        &c.captures[0].values,
        &p.policy,
        &case.work,
        &case.context,
    )
    .unwrap();
    let report = probe(c, r, &p, &[Published::from_checked(key, &checked)]).unwrap();
    assert_eq!(report.first_difference, Some((key, "out.0".into())));
}
