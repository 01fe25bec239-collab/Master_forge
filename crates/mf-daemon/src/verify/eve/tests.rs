use super::*;
use mf_check::{Metric, Run, Tensor};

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
    with_outputs(vec![output("out.0"), output("state.h")])
}
fn with_outputs(outputs: Vec<Continuous>) -> (Plan, Finished, Finished, Published) {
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
    let values: Vec<_> = outputs
        .iter()
        .enumerate()
        .map(|(i, out)| {
            let value = (i + 1) as f64;
            Observation::native(
                run.clone(),
                &out.name,
                Tensor::new("float64", vec![1], value.to_le_bytes().to_vec()),
            )
        })
        .collect();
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
fn reversed_captures_follow_declared_order() {
    for outputs in [
        (0..=10).map(|i| output(&format!("out.{i}"))).collect(),
        vec![output("state.h"), output("out.0")],
    ] {
        let (plan, mut candidate, mut reference, commit) = with_outputs(outputs);
        let key = commit.key;
        candidate.captures[0].values.reverse();
        reference.captures[0].values.reverse();
        let report = probe(candidate, reference, &plan, &[commit]).unwrap();
        let group = &report.cases[&key];
        assert_eq!(mf_check::consume(group, group.required()).status(), "Pass");
        assert!(report.first_difference.is_none());
    }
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

#[test]
fn foreign_capture_keys_on_either_side() {
    for role in [Side::Candidate, Side::Reference] {
        let (p, mut c, mut r, commit) = fixture();
        let side = if role == Side::Candidate {
            &mut c
        } else {
            &mut r
        };
        let mut extra = side.captures[0].clone();
        extra.key.case += 1;
        side.captures.push(extra);
        assert_eq!(
            probe(c, r, &p, &[commit]).unwrap_err(),
            Fault::ForeignMember
        );
    }
}

#[test]
fn foreign_output_names_on_either_side() {
    for role in [Side::Candidate, Side::Reference] {
        let (p, mut c, mut r, commit) = fixture();
        let side = if role == Side::Candidate {
            &mut c
        } else {
            &mut r
        };
        let values = &mut side.captures[0].values;
        let mut extra = values[0].clone();
        extra.output = "out.foreign".into();
        values.push(extra);
        assert_eq!(
            probe(c, r, &p, &[commit]).unwrap_err(),
            Fault::ForeignMember
        );
    }
}

#[test]
fn foreign_publication_key() {
    let (p, c, r, commit) = fixture();
    let extra = Published {
        key: Key { case: 0, repeat: 1 },
        bindings: commit.bindings.clone(),
    };
    assert_eq!(
        probe(c, r, &p, &[commit, extra]).unwrap_err(),
        Fault::ForeignMember
    );
}

#[test]
fn observed_miss_without_replay_is_inconclusive() {
    let (p, mut c, r, _) = fixture();
    let capture = &mut c.captures[0];
    let key = capture.key;
    capture.values[0].data = mf_check::Data::Native {
        tensor: Tensor::new("float64", vec![1], 3f64.to_le_bytes().to_vec()),
        mask: None,
    };
    let case = &p.cases[&key];
    let checked = mf_check::check(
        &r.captures[0].values,
        &capture.values,
        &p.policy,
        &case.work,
        &case.context,
    )
    .unwrap();
    let report = probe(c, r, &p, &[Published::from_checked(key, &checked)]).unwrap();
    let group = &report.cases[&key];
    let receipt = group
        .receipts()
        .iter()
        .map(|r| r.view())
        .find(|v| v.output() == "out.0")
        .unwrap();
    assert_eq!(receipt.status(), "Inconclusive");
    assert_eq!(receipt.reason(), "WitnessNotReplayed");
    assert_eq!(
        mf_check::consume(group, group.required()).status(),
        "Unknown"
    );
    assert_eq!(report.first_difference, Some((key, "out.0".into())));
}

#[test]
fn empty_workload_id_is_invalid() {
    let (p, _, _, _) = fixture();
    let mut cases: Vec<_> = p.cases.into_values().collect();
    cases[0].context.run.workload.clear();
    cases[0].work.id.clear();
    assert!(matches!(
        Plan::new(
            "test",
            1,
            vec![output("out.0")],
            cases,
            Some(1),
            Some(9),
            Some(1)
        ),
        Err(Fault::InvalidPlan)
    ));
}

fn screen_request(record: &Calibration) -> (Vec<Continuous>, Vec<Case>) {
    let (p, _, _, _) = fixture();
    let mut case = p.cases.into_values().next().unwrap();
    case.work = record.workload.clone();
    case.context.run.workload = case.work.id.clone();
    let mut out = output("out.0");
    out.candidate_dtype = record.workload.dtype.clone();
    out.checks = vec![Check::EmpiricalScreen {
        calibration: record.clone(),
        joint: false,
    }];
    let mut evidence = mf_check::Evidence::new(case.context.run.clone(), "out.0");
    evidence.tier_p_attested = Some(true);
    case.context.evidence.push(evidence);
    (vec![out, output("state.h")], vec![case])
}

fn recurrence() -> Calibration {
    Calibration {
        id: "linear-v1".into(),
        workload: Workload {
            id: "trace".into(),
            op: "linrec".into(),
            t: 1024,
            d: 256,
            c: 1,
            device: "cpu".into(),
            implementation: "seq".into(),
            dtype: "float32".into(),
            population: BTreeMap::from([("sigma".into(), mf_check::Population::Number(1.))]),
        },
        threshold: 0.0000019683837890625,
    }
}

#[test]
fn screen_needs_independent_review() {
    let mut other = recurrence();
    other.workload.op = "unregistered".into();
    other.workload.implementation = "other".into();
    other.workload.t = 1;
    other.workload.d = 1;
    other.workload.dtype = "float64".into();
    other.threshold = 0.125;
    for record in [recurrence(), other] {
        let (outputs, cases) = screen_request(&record);
        assert!(matches!(
            Plan::new("screen", 1, outputs, cases, Some(1), Some(9), Some(1)),
            Err(Fault::NoCalibratedPolicyForScope)
        ));
    }
}

#[test]
fn reviewed_screen_matches_exact_record_and_case() {
    let approved = recurrence();
    let plan = |record: &Calibration, outputs: Vec<Continuous>, cases: Vec<Case>| {
        Plan::with_reviewed(
            "screen",
            1,
            outputs,
            cases,
            (Some(1), Some(9), Some(1)),
            std::slice::from_ref(record),
        )
    };
    let (outputs, cases) = screen_request(&approved);
    assert!(plan(&approved, outputs, cases).is_ok());
    let refused = |result| assert!(matches!(result, Err(Fault::NoCalibratedPolicyForScope)));
    let mut changed = approved.clone();
    changed.id.push('2');
    let (outputs, cases) = screen_request(&changed);
    refused(plan(&approved, outputs, cases));
    let mut altered = approved.clone();
    altered.threshold = altered.threshold.next_up();
    let (outputs, cases) = screen_request(&altered);
    refused(plan(&approved, outputs, cases));
    let mut population = approved.clone();
    population
        .workload
        .population
        .insert("sigma".into(), mf_check::Population::Number(2.));
    let (outputs, cases) = screen_request(&population);
    refused(plan(&approved, outputs, cases));
    let (outputs, mut cases) = screen_request(&approved);
    cases[0].work.t += 1;
    refused(plan(&approved, outputs, cases));
    let (mut outputs, cases) = screen_request(&approved);
    let Check::EmpiricalScreen { calibration, .. } = &mut outputs[0].checks[0] else {
        panic!("expected an empirical screen");
    };
    calibration.workload.t = 1025;
    refused(plan(&approved, outputs, cases));
    let (mut outputs, cases) = screen_request(&approved);
    outputs[0].candidate_dtype = "float64".into();
    refused(plan(&approved, outputs, cases));
    let mut other = approved;
    other.workload.op = "unregistered".into();
    let (outputs, cases) = screen_request(&other);
    refused(plan(&other, outputs, cases));
}
