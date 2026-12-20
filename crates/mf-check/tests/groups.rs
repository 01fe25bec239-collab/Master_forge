use mf_check::*;

fn run() -> Run {
    Run {
        subject: "model".into(),
        workload: "probe".into(),
        attempt: 1,
        epoch: 2,
        seeds: vec![7],
        input: "case".into(),
        reference: "cpu".into(),
        carry: "start".into(),
        provenance: "trace".into(),
        evaluator: "v1".into(),
    }
}

fn work() -> Workload {
    Workload {
        id: "probe".into(),
        ..Workload::default()
    }
}

fn target(name: &str) -> Output {
    Output::Continuous(Continuous {
        name: name.into(),
        reference_dtype: "float64".into(),
        candidate_dtype: "float64".into(),
        shape: vec![1],
        expect_nonfinite: false,
        bound_id: None,
        checks: vec![Check::AccuracyTarget {
            metric: Metric::RelativeL2,
            threshold: 0.5,
            units: "ratio".into(),
        }],
    })
}

fn tensor(v: f64) -> Tensor {
    Tensor::new("float64", vec![1], v.to_le_bytes().to_vec())
}

fn obs(name: &str, v: f64) -> Observation {
    Observation::native(run(), name, tensor(v))
}

fn ctx() -> Context {
    Context {
        run: run(),
        evidence: vec![],
    }
}

#[test]
fn partial_group_is_refused() {
    let p = Policy::new("accuracy", 1, vec![target("a"), target("b")]).unwrap();
    assert!(check(&[obs("a", 1.)], &[obs("a", 1.)], &p, &work(), &ctx()).is_err());
}

#[test]
fn mixed_run_is_refused() {
    let p = Policy::new("accuracy", 1, vec![target("a"), target("b")]).unwrap();
    let mut candidate = [obs("a", 1.), obs("b", 1.)];
    candidate[1].run.attempt += 1;
    assert!(
        check(
            &[obs("a", 1.), obs("b", 1.)],
            &candidate,
            &p,
            &work(),
            &ctx()
        )
        .is_err()
    );
}

#[test]
fn unreplayed_witness_is_unknown() {
    let p = Policy::new("accuracy", 1, vec![target("a")]).unwrap();
    let mut context = ctx();
    let mut e = Evidence::new(run(), "a");
    e.witness = Some(Replay {
        id: "witness".into(),
        words: tensor(1.),
    });
    context.evidence.push(e);
    let group = check(&[obs("a", 1.)], &[obs("a", 2.)], &p, &work(), &context).unwrap();
    assert_eq!(group[0].view().reason(), "WitnessNotReplayed");
    assert_eq!(consume(&group, group.required()).status(), "Unknown");
}

#[test]
fn invalid_reference_is_local_and_cannot_blame_candidate() {
    let p = Policy::new("accuracy", 1, vec![target("a"), target("b")]).unwrap();
    let mut context = ctx();
    let mut e = Evidence::new(run(), "b");
    e.witness = Some(Replay {
        id: "replay".into(),
        words: tensor(3.),
    });
    context.evidence.push(e);
    let group = check(
        &[obs("a", f64::NAN), obs("b", 1.)],
        &[obs("a", f64::INFINITY), obs("b", 3.)],
        &p,
        &work(),
        &context,
    )
    .unwrap();
    assert_eq!(group[0].view().reason(), "ReferenceInvalid");
    assert_eq!(group[0].view().status(), "Inconclusive");
    assert_eq!(group[1].view().status(), "Disproven");
    assert_eq!(consume(&group[1..], group.required()).status(), "Fail");
    assert_eq!(consume(&group, group.required()).status(), "Fail");
}

#[test]
fn committed_group_precedes_singleton_delivery() {
    let p = Policy::new("accuracy", 1, vec![target("a"), target("b")]).unwrap();
    let refs = [obs("a", 1.), obs("b", 1.)];
    let good = check(&refs, &refs, &p, &work(), &ctx()).unwrap();
    let changed = check(&refs, &[obs("a", 1.), obs("b", 1.125)], &p, &work(), &ctx()).unwrap();
    assert_eq!(consume(&good, good.required()).status(), "Pass");
    assert_eq!(consume(&good[..1], good.required()).status(), "Unknown");
    let torn = consume(&changed[..1], good.required());
    assert_eq!(torn.status(), "Unknown");
    assert_eq!(torn.requirements()[0].reason(), "ConflictingReceipts");
}

fn continuous(checks: Vec<Check>) -> Continuous {
    let Output::Continuous(mut c) = target("a") else {
        unreachable!()
    };
    c.checks = checks;
    c
}

fn one(c: Continuous, reference: f64, candidate: f64, e: Evidence) -> Group {
    let p = Policy::new("v", 1, vec![Output::Continuous(c)]).unwrap();
    let mut context = ctx();
    context.evidence.push(e);
    check(
        &[obs("a", reference)],
        &[obs("a", candidate)],
        &p,
        &work(),
        &context,
    )
    .unwrap()
}

#[test]
fn witnessed_bound_refutation_preserves_replay_and_warns() {
    let mut c = continuous(vec![
        Check::ScheduleConformance {
            schedule: "s".into(),
        },
        Check::WithinCertifiedBound,
    ]);
    c.bound_id = Some("limit".into());
    let mut e = Evidence::new(run(), "a");
    e.schedule = Some(Replay {
        id: "s".into(),
        words: tensor(1.5),
    });
    e.witness = e.schedule.clone();
    e.bound = Some(Bound {
        id: "limit".into(),
        hypotheses_checked: true,
        radii: vec![0.5],
    });
    let at = one(c.clone(), 1., 1.5, e.clone());
    assert_eq!(consume(&at, at.required()).status(), "Pass");
    assert!(at.warnings().is_empty());
    e.bound.as_mut().unwrap().radii[0] = 0.5_f64.next_down();
    let above = one(c.clone(), 1., 1.5, e.clone());
    assert_eq!(above[0].view().status(), "Proven");
    assert_eq!(above[1].view().reason(), "BoundExceeded");
    assert_eq!(above.warnings().len(), 1);
    assert_eq!(consume(&above, above.required()).status(), "Fail");
    let conflict = consume(&above, at.required());
    assert!(
        conflict
            .requirements()
            .iter()
            .all(|r| r.reason() == "ConflictingReceipts")
    );
    c.checks.pop();
    let only_replay = one(c.clone(), 1., 1.5, e.clone());
    assert_eq!(
        consume(&only_replay, only_replay.required()).status(),
        "Pass"
    );
    assert_eq!(only_replay.warnings().len(), 1);
    e.schedule = None;
    e.bound.as_mut().unwrap().id = "wrong".into();
    assert_eq!(
        one(c, 1., 1.5, e)[0].view().reason(),
        "ScheduleNotIdentified"
    );
}

#[test]
fn empty_trace_is_never_success_even_with_empty_masks() {
    let mut c = continuous(vec![Check::ScheduleConformance {
        schedule: "s".into(),
    }]);
    c.shape = vec![0];
    let p = Policy::new("schedule", 1, vec![Output::Continuous(c)]).unwrap();
    let empty = Observation::native(run(), "a", Tensor::new("float64", vec![0], vec![]));
    let x = [empty];
    let group = check(&x, &x, &p, &work(), &ctx()).unwrap();
    assert_eq!(group[0].view().reason(), "NoObservations");
    assert_eq!(consume(&group, group.required()).status(), "Unknown");
    let bad = check(&x, &[obs("a", 0.)], &p, &work(), &ctx()).unwrap();
    assert_eq!(bad[0].view().reason(), "Structural(ShapeMismatch)");
}

#[test]
fn wrong_workload_cannot_inherit_an_attested_screen() {
    let mut record = Calibration {
        id: "linear-v1".into(),
        workload: work(),
        threshold: 0.,
    };
    record.workload.id = "other".into();
    assert!(tier_p_threshold(&record, &work()).is_err());
    let mut e = Evidence::new(run(), "a");
    e.tier_p_attested = Some(true);
    let c = continuous(vec![Check::EmpiricalScreen {
        calibration: record,
        joint: false,
    }]);
    let group = one(c, 1., 1., e);
    assert_eq!(group[0].view().reason(), "NoCalibratedPolicyForScope");
    assert_eq!(consume(&group, group.required()).status(), "Unknown");
}

#[test]
fn policy_version_and_current_attempt_are_selection_keys() {
    let p = Policy::new("a", 1, vec![target("a")]).unwrap();
    let q = Policy::new("a", 2, vec![target("a")]).unwrap();
    let x = [obs("a", 1.)];
    let first = check(&x, &x, &p, &work(), &ctx()).unwrap();
    let other = check(&x, &x, &q, &work(), &ctx()).unwrap();
    assert_eq!(consume(&first, other.required()).status(), "Unknown");
    let mut y = x;
    y[0].run.epoch += 1;
    let mut context = ctx();
    context.run.epoch += 1;
    let newer = check(&y, &y, &p, &work(), &context).unwrap();
    assert_eq!(consume(&first, newer.required()).status(), "Unknown");
}

#[test]
fn signed_zero_replay_differs_while_exact_absolute_error_is_zero() {
    let c = continuous(vec![
        Check::ScheduleConformance {
            schedule: "s".into(),
        },
        Check::AccuracyTarget {
            metric: Metric::AbsoluteL2,
            threshold: 0.,
            units: "u".into(),
        },
    ]);
    let mut e = Evidence::new(run(), "a");
    e.schedule = Some(Replay {
        id: "s".into(),
        words: tensor(0.),
    });
    let group = one(c, 0., -0., e);
    assert_eq!(group[0].view().reason(), "ReplayDiffers");
    assert_eq!(group[1].view().status(), "EmpiricallyValidated");
    assert_eq!(consume(&group, group.required()).status(), "Fail");
}

#[test]
fn screen_records_only_selected_oracles() {
    let record = Calibration {
        id: "fit-v1".into(),
        workload: work(),
        threshold: 0.,
    };
    let mut e = Evidence::new(run(), "a");
    e.tier_p_attested = Some(true);
    for joint in [false, true] {
        let c = continuous(vec![Check::EmpiricalScreen {
            calibration: record.clone(),
            joint,
        }]);
        let group = one(c, 1., 1., e.clone());
        let r = group[0].view();
        assert_eq!(r.policy(), ("v", 1));
        assert_eq!(r.subject(), "model");
        assert_eq!(r.workload(), "probe");
        if joint {
            assert_eq!(r.reason(), "MissingRequiredEvidence");
            assert_eq!(
                r.calibrations().collect::<Vec<_>>(),
                ["fit-v1", "W2-B4-magnitude-oracle@1.1"]
            );
        } else {
            assert_eq!(r.status(), "EmpiricallyValidated");
            assert_eq!(r.calibrations().collect::<Vec<_>>(), ["fit-v1"]);
        }
    }
}
