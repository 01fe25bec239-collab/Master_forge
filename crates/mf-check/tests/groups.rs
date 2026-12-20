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
        op: "linear".into(),
        t: 1024,
        d: 1,
        c: 1,
        dtype: "float64".into(),
        device: "cpu".into(),
        implementation: "linear".into(),
        population: [("sigma".into(), Population::Number(1.))].into(),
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

fn scan() -> Workload {
    Workload {
        op: "chunked_scan".into(),
        implementation: "impls.scan_chunked".into(),
        t: 128,
        d: 4,
        c: 8,
        dtype: "float32".into(),
        population: [
            ("decay".into(), Population::Bounds(vec![0.5, 1.])),
            ("b_scale".into(), Population::Number(1.)),
        ]
        .into(),
        ..work()
    }
}

#[test]
fn only_finite_ordered_populations_can_be_calibrated() {
    let mut w = scan();
    assert_eq!(scope_check(&w, Oracle::Magnitude), Ok(Regime::ScanRandom));
    for invalid in [
        Population::Bounds(vec![1., 0.5]),
        Population::Bounds(vec![0.5, f64::INFINITY]),
        Population::Bounds(vec![f64::NEG_INFINITY, 1.]),
        Population::Bounds(vec![0.5]),
        Population::Bounds(vec![0.5, 0.75, 1.]),
        Population::Number(f64::NAN),
    ] {
        w.population.insert("decay".into(), invalid);
        let record = Calibration {
            id: "probe".into(),
            workload: w.clone(),
            threshold: 0.,
        };
        assert!(tier_p_threshold(&record, &w).is_err());
        assert!(scope_check(&w, Oracle::Magnitude).is_err());
    }
    let mut w = scan();
    w.population
        .insert("decay".into(), Population::Bounds(vec![0.005, 0.99]));
    assert!(scope_check(&w, Oracle::Magnitude).is_err());
    let missing = Workload {
        id: "probe".into(),
        ..Default::default()
    };
    let record = Calibration {
        id: "probe".into(),
        workload: missing.clone(),
        threshold: 0.,
    };
    assert!(tier_p_threshold(&record, &missing).is_err());
}

#[test]
fn joint_screen_checks_both_runs_and_selected_dtype() {
    let test = |w: Workload, joint, mag: Option<f64>, threshold: f64, replay: bool| {
        let mut c = continuous(vec![Check::EmpiricalScreen {
            calibration: Calibration {
                id: "screen".into(),
                workload: w.clone(),
                threshold,
            },
            joint,
        }]);
        c.candidate_dtype = "float32".into();
        let p = Policy::new("joint", 1, vec![Output::Continuous(c)]).unwrap();
        let mut e = Evidence::new(run(), "a");
        e.tier_p_attested = Some(true);
        e.magnitude = mag.map(|m| Magnitudes {
            n: 1,
            values: vec![m],
            in_scope: true,
        });
        let words = Tensor::new("float32", vec![1], 1_f32.next_up().to_le_bytes().to_vec());
        if replay {
            e.witness = Some(Replay {
                id: "seen".into(),
                words: words.clone(),
            });
        }
        let candidate = Observation::native(run(), "a", words);
        let context = Context {
            run: run(),
            evidence: vec![e],
        };
        check(&[obs("a", 1.)], &[candidate], &p, &w, &context).unwrap()[0]
            .view()
            .reason()
            .to_owned()
    };
    let epsilon = f32::EPSILON as f64;
    assert_eq!(test(scan(), true, Some(1.), epsilon, false), "Validated");
    assert_eq!(
        test(scan(), true, Some(0.), epsilon, false),
        "OracleDisagreement"
    );
    assert_eq!(
        test(scan(), true, Some(0.), epsilon.next_down(), false),
        "WitnessNotReplayed"
    );
    assert_eq!(
        test(scan(), true, Some(0.), epsilon.next_down(), true),
        "ThresholdExceeded"
    );
    assert_eq!(
        test(work(), true, None, epsilon, false),
        "MissingRequiredEvidence"
    );
    assert_eq!(
        test(work(), true, Some(1.), epsilon, false),
        "NoCalibratedPolicyForScope"
    );
    assert_eq!(
        test(work(), false, None, epsilon, false),
        "NoCalibratedPolicyForScope"
    );
}

#[test]
fn widening_needs_an_exact_part_for_every_weight_or_a_dyadic_inverse() {
    use mf_types::Dyadic;
    let one = Dyadic::from_int(1);
    let three = Dyadic::from_int(3);
    let rounded = Dyadic::from_f64(1. / 3.).unwrap();
    assert!(check_widening(3, &[one], None).is_err());
    assert!(check_widening(3, &[one], Some(&[rounded])).is_err());
    assert!(check_widening(3, &[three, one], Some(&[one])).is_err());
    assert!(check_widening(3, &[three, one], Some(&[one, one])).is_err());
    assert!(check_widening(3, &[three], Some(&[one])).is_ok());
    assert!(check_widening(2, &[one], None).is_ok());
    assert!(check_widening(2, &[one], Some(&[one])).is_err());
    assert!(check_widening(0, &[Dyadic::ZERO], Some(&[one])).is_err());
    assert!(check_widening(2, &[Dyadic::from_parts(1, i32::MIN).unwrap()], None).is_err());
}

#[test]
fn calibrated_regimes_keep_endpoint_slack_and_whole_populations() {
    let mut w = scan();
    w.op = "attention".into();
    w.implementation = "impls.attn_online".into();
    w.t = 64;
    w.population = [("dist".into(), Population::Categories(vec!["normal".into()]))].into();
    let ceiling = 100.0_f64 * (1. + 1. / 8388608.);
    for (x, valid) in [
        (ceiling.next_down(), true),
        (ceiling, true),
        (ceiling.next_up(), false),
    ] {
        w.population.insert("sigma".into(), Population::Number(x));
        assert_eq!(scope_check(&w, Oracle::Magnitude).is_ok(), valid);
    }
    w.population.insert("sigma".into(), Population::Number(1.));
    w.population.insert(
        "dist".into(),
        Population::Categories(vec!["normal".into(), "spike".into()]),
    );
    assert!(scope_check(&w, Oracle::Magnitude).is_err());
    let mut w = scan();
    w.population
        .insert("decay".into(), Population::Bounds(vec![0.0001, 0.01]));
    assert_eq!(scope_check(&w, Oracle::Magnitude), Ok(Regime::ScanGrid));
    w.population.insert("decay".into(), Population::Number(0.1));
    assert_eq!(scope_check(&w, Oracle::Magnitude), Ok(Regime::ScanBand));
    w.device = "gpu".into();
    assert!(scope_check(&w, Oracle::Magnitude).is_err());
}
