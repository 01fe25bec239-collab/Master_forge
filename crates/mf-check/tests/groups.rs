#![forbid(unsafe_code)]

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

fn frame(tag: u8, bytes: &[u8]) -> Vec<u8> {
    [&[tag][..], &(bytes.len() as u64).to_be_bytes(), bytes].concat()
}

fn field(name: &str, value: Vec<u8>) -> Vec<u8> {
    [frame(b's', name.as_bytes()), value].concat()
}

fn declaration(dtype: &str) -> Vec<u8> {
    frame(
        b'm',
        &[
            field("dtype", frame(b's', dtype.as_bytes())),
            field("shape", frame(b'l', &frame(b'i', &[1]))),
        ]
        .concat(),
    )
}

fn token(value: i64) -> Observation {
    let data = frame(
        b't',
        &[
            frame(b's', b"int64"),
            frame(b'l', &frame(b'i', &[1])),
            frame(b'y', &value.to_le_bytes()),
        ]
        .concat(),
    );
    Observation {
        run: run(),
        output: "a".into(),
        data: Data::Document(data),
    }
}

fn discrete(check: &str, scope: &str) -> Discrete {
    Discrete {
        name: "a".into(),
        check: check.into(),
        declaration: declaration("int64"),
        accepted_scopes: vec![scope.into()],
    }
}

#[test]
fn sampled_requests_cannot_select_any_public_check() {
    for kind in [
        "coupled-replay",
        "rejection-screen",
        "sampled",
        "both",
        "CoupledReplay",
        "RejectionScreen",
        "coupled-replay,rejection-screen",
        "rejection-screen,coupled-replay",
    ] {
        let output = Output::Discrete(discrete(kind, "exact"));
        assert!(
            Policy::new("v", 1, vec![output]).is_err(),
            "unexpected approval of sampled check {kind}"
        );
    }
    for kind in ["tokens", "argmax", "topk"] {
        for scope in ["coupled-replay", "rejection-screen", "sampled"] {
            let output = Output::Discrete(discrete(kind, scope));
            assert!(
                Policy::new("v", 1, vec![output]).is_err(),
                "unexpected approval of {kind} with sampled scope {scope}"
            );
        }
    }
}

#[test]
fn sampled_fields_do_not_activate_sampling_through_native_checks() {
    for kind in ["tokens", "argmax", "topk"] {
        let output = Output::Discrete(discrete(kind, "exact"));
        let p = Policy::new("v", 1, vec![output]).unwrap();
        let input = [token(1)];
        for name in [
            "ref_replay",
            "ref_probs",
            "cdf_allow",
            "replay",
            "alpha",
            "prob_allow",
            "counts_of",
            "counts",
            "sampler",
            "profile",
            "check",
        ] {
            let mut e = Evidence::new(run(), "a");
            e.records = vec![frame(b'm', &field(name, frame(b's', b"coupled-replay")))];
            let context = Context {
                run: run(),
                evidence: vec![e],
            };
            let group = check(&input, &input, &p, &work(), &context).unwrap();
            assert_eq!(group.len(), 1);
            assert_eq!(group[0].view().check(), kind);
            assert_eq!(group[0].view().reason(), format!("InvalidPolicy({name})"));
            assert_eq!(consume(&group, group.required()).status(), "Unknown");

            let mut d = discrete(kind, "exact");
            d.declaration = frame(b'm', &field(name, frame(b's', b"rejection-screen")));
            let other = Policy::new("v", 1, vec![Output::Discrete(d)]).unwrap();
            let g = check(&input, &input, &other, &work(), &ctx()).unwrap();
            assert_eq!(g[0].view().reason(), format!("InvalidPolicy({name})"));
            assert_eq!(consume(&g, g.required()).status(), "Unknown");
        }
    }
}

fn reject_float8(dtype: &str) {
    for reference in [true, false] {
        let Output::Continuous(mut c) = target("a") else {
            unreachable!()
        };
        if reference {
            c.reference_dtype = dtype.into();
        } else {
            c.candidate_dtype = dtype.into();
        }
        assert!(
            Policy::new("v", 1, vec![Output::Continuous(c)]).is_err(),
            "unexpected approval of {dtype}"
        );
    }
    let mut w = work();
    w.dtype = dtype.into();
    let cal = Calibration {
        id: "fit".into(),
        workload: w.clone(),
        threshold: 0.,
    };
    assert!(tier_p_threshold(&cal, &w).is_err());
    assert!(scope_check(&w, Oracle::Magnitude).is_err());
    let mut d = discrete("tokens", "exact");
    d.declaration = declaration(dtype);
    let p = Policy::new("v", 1, vec![Output::Discrete(d)]).unwrap();
    let input = [token(0)];
    let g = check(&input, &input, &p, &work(), &ctx()).unwrap();
    assert_eq!(g[0].view().reason(), "InvalidPolicy(dtype)");
    assert_eq!(consume(&g, g.required()).status(), "Unknown");
    let p = Policy::new("v", 1, vec![target("a")]).unwrap();
    let fp8 = Observation::native(run(), "a", Tensor::new(dtype, vec![1], vec![0]));
    let g = check(&[obs("a", 0.)], &[fp8], &p, &work(), &ctx()).unwrap();
    assert_eq!(g[0].view().reason(), "Structural(DTypeMismatch)");
    assert_eq!(consume(&g, g.required()).status(), "Fail");
}

#[test]
fn no_e4m3_approval() {
    for dtype in ["float8_e4m3fn", "float8_e4m3fnuz", "E4M3", "fp8_e4m3"] {
        reject_float8(dtype);
    }
}

#[test]
fn no_e5m2_approval() {
    for dtype in ["float8_e5m2", "float8_e5m2fnuz", "E5M2", "fp8_e5m2"] {
        reject_float8(dtype);
    }
}

#[test]
fn native_token_ids_and_disputed_snapshots_reach_the_fold() {
    let p = Policy::new(
        "native",
        1,
        vec![Output::Discrete(discrete("tokens", "exact"))],
    )
    .unwrap();
    let x = [token(1 << 53)];
    let y = [token((1 << 53) + 1)];
    let same = check(&x, &x, &p, &work(), &ctx()).unwrap();
    let next = check(&x, &y, &p, &work(), &ctx()).unwrap();
    assert_eq!(consume(&same, same.required()).status(), "Pass");
    assert_eq!(consume(&next, next.required()).status(), "Fail");
    assert_ne!(next[0].view().witness().unwrap(), run().input);
    assert_ne!(
        next[0].view().discrete_snapshot(),
        same[0].view().discrete_snapshot()
    );
    let together = [same[0].clone(), next[0].clone()];
    let disputed = consume(&together, same.required());
    assert_eq!(disputed.status(), "Unknown");
    assert_eq!(disputed.requirements()[0].reason(), "ConflictingReceipts");
}

fn masked(tensor: Tensor, value: u8) -> Observation {
    Observation {
        run: run(),
        output: "a".into(),
        data: Data::Native {
            tensor,
            mask: Some(Tensor::new("bool", vec![1], vec![value])),
        },
    }
}

#[test]
fn seeded_native_word_mask_replay_and_radius_decoding() {
    let mut seed = 0x7c51_3110_1157_117d_u64;
    for (dtype, width, inf) in [
        ("float16", 2, 0x7c00_u64),
        ("bfloat16", 2, 0x7f80),
        ("float32", 4, 0x7f80_0000),
        ("float64", 8, 0x7ff0_0000_0000_0000),
    ] {
        let mut c = continuous(vec![
            Check::ScheduleConformance {
                schedule: "run".into(),
            },
            Check::WithinCertifiedBound,
            Check::AccuracyTarget {
                metric: Metric::AbsoluteL2,
                threshold: 0.,
                units: "u".into(),
            },
        ]);
        c.bound_id = Some("zero".into());
        c.reference_dtype = dtype.into();
        c.candidate_dtype = dtype.into();
        let p = Policy::new("native", 1, vec![Output::Continuous(c)]).unwrap();
        let sign = 1_u64 << (8 * width - 1);
        let native = |n: u64| Tensor::new(dtype, vec![1], n.to_le_bytes()[..width].to_vec());
        let mut words = vec![
            0,
            sign,
            1,
            sign | 1,
            inf - 1,
            sign | (inf - 1),
            inf,
            sign | inf,
            inf | 1,
        ];
        for _ in 0..32 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            words.push(seed);
        }
        for bits in words {
            let r = native(0);
            let y = native(bits);
            let mut e = Evidence::new(run(), "a");
            e.schedule = Some(Replay {
                id: "run".into(),
                words: y.clone(),
            });
            e.witness = e.schedule.clone();
            e.bound = Some(Bound {
                id: "zero".into(),
                hypotheses_checked: true,
                radii: vec![0.],
            });
            let context = Context {
                run: run(),
                evidence: vec![e],
            };
            let compare = |r, y| check(&[r], &[y], &p, &work(), &context).unwrap();
            let good = compare(masked(r.clone(), 1), masked(y.clone(), 1));
            let magnitude = bits & (sign - 1);
            if magnitude >= inf {
                assert!(
                    good.iter()
                        .all(|x| x.view().reason() == "Structural(NonFiniteCandidate)")
                );
            } else {
                assert_eq!(good[0].view().reason(), "ExactReplay");
                assert_eq!(
                    good[1].view().reason(),
                    if magnitude == 0 {
                        "WithinBound"
                    } else {
                        "BoundExceeded"
                    }
                );
                assert_eq!(
                    good[2].view().status(),
                    if magnitude == 0 {
                        "EmpiricallyValidated"
                    } else {
                        "Disproven"
                    }
                );
            }
            assert_eq!(
                consume(&good, good.required()).status(),
                if magnitude == 0 { "Pass" } else { "Fail" }
            );
            for (rm, ym, reason) in [
                (0, 0, "NoObservations"),
                (1, 0, "Structural(MaskMismatch)"),
                (2, 1, "ReferenceInvalid"),
                (0, 2, "Structural(MaskMismatch)"),
            ] {
                let g = compare(masked(r.clone(), rm), masked(y.clone(), ym));
                assert!(g.iter().all(|x| x.view().reason() == reason));
            }
            let short = Tensor::new(dtype, vec![1], y.bytes[..width - 1].to_vec());
            let g = compare(masked(r, 1), masked(short, 1));
            assert_eq!(g[0].view().reason(), "Structural(ShapeMismatch)");
        }
    }
}

#[test]
fn declared_nonfinite_classes_and_empty_finite_domain() {
    let mut c = continuous(vec![Check::AccuracyTarget {
        metric: Metric::AbsoluteL2,
        threshold: 0.,
        units: "u".into(),
    }]);
    c.expect_nonfinite = true;
    for (reference, candidate, why) in [
        (
            f64::NAN,
            f64::from_bits(0x7ff0_0000_0000_0001),
            "TargetUndefined",
        ),
        (f64::INFINITY, f64::INFINITY, "TargetUndefined"),
        (
            f64::INFINITY,
            f64::NEG_INFINITY,
            "Structural(NonFiniteMismatch)",
        ),
        (f64::NAN, 0., "Structural(NonFiniteMismatch)"),
        (0., f64::INFINITY, "Structural(NonFiniteCandidate)"),
    ] {
        let g = one(c.clone(), reference, candidate, Evidence::new(run(), "a"));
        assert_eq!(g[0].view().reason(), why);
    }
}

#[test]
fn huge_exact_ratio_is_defined_even_when_display_would_overflow() {
    let c = continuous(vec![Check::AccuracyTarget {
        metric: Metric::RelativeL2,
        threshold: f64::MAX,
        units: "ratio".into(),
    }]);
    let mut e = Evidence::new(run(), "a");
    let candidate = 2_f64.powi(1000);
    e.witness = Some(Replay {
        id: "seen".into(),
        words: tensor(candidate),
    });
    let g = one(c, 2_f64.powi(-1000), candidate, e);
    assert_eq!(g[0].view().status(), "Disproven");
    assert_eq!(g[0].view().witness(), Some("seen"));
}

#[test]
fn invalid_evidence_is_refused_before_comparison() {
    let p = Policy::new("v", 1, vec![target("a")]).unwrap();
    let e = Evidence::new(run(), "a");
    let mut foreign = e.clone();
    foreign.run.attempt += 1;
    for evidence in [
        vec![foreign],
        vec![Evidence::new(run(), "unknown")],
        vec![e.clone(), e],
    ] {
        let x = [obs("a", 1.)];
        assert_eq!(
            check(
                &x,
                &x,
                &p,
                &work(),
                &Context {
                    run: run(),
                    evidence
                }
            )
            .unwrap_err()
            .code
            .get(),
            4010
        );
    }
}

fn calibrated(w: &Workload, threshold: f64) -> Calibration {
    Calibration {
        id: "fit".into(),
        workload: w.clone(),
        threshold,
    }
}

#[test]
fn infinite_population_is_outside_tier_p() {
    for n in [f64::INFINITY, f64::NEG_INFINITY] {
        let mut w = work();
        w.population.insert("sigma".into(), Population::Number(n));
        assert!(tier_p_threshold(&calibrated(&w, 0.), &w).is_err());
    }
}

fn with_bound(radius: f64) -> (Continuous, Evidence) {
    let mut c = continuous(vec![
        Check::ScheduleConformance {
            schedule: "schedule".into(),
        },
        Check::WithinCertifiedBound,
    ]);
    c.bound_id = Some("limit".into());
    let mut e = Evidence::new(run(), "a");
    e.bound = Some(Bound {
        id: "limit".into(),
        hypotheses_checked: true,
        radii: vec![radius],
    });
    e.witness = Some(Replay {
        id: "witness".into(),
        words: tensor(2.),
    });
    (c, e)
}

#[test]
fn bad_radius_and_wrong_schedule_do_not_decide() {
    for radius in [-1., f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let (c, mut e) = with_bound(radius);
        e.schedule = Some(Replay {
            id: "unrelated".into(),
            words: tensor(2.),
        });
        let g = one(c, 1., 2., e);
        assert_eq!(g[0].view().reason(), "ScheduleNotIdentified");
        assert_eq!(g[1].view().reason(), "BoundInapplicable(hypothesis)");
        assert_eq!(consume(&g, g.required()).status(), "Unknown");
    }
}

// For zeros and subnormals the signed fraction is the exact integer
// coefficient of 2^-1074. No floating arithmetic or product helpers needed.
fn subnormal_units(bits: u64) -> i64 {
    assert_eq!((bits >> 52) & 0x7ff, 0);
    let fraction = (bits & ((1 << 52) - 1)) as i64;
    if bits >> 63 == 0 { fraction } else { -fraction }
}

fn check_subnormal_sign(x: f64, units: i64) {
    let w = work();
    let threshold = tier_p_threshold(&calibrated(&w, x), &w);
    assert_eq!(threshold.is_err(), units < 0);
    if let Ok(value) = threshold {
        assert_eq!(value.to_bits(), x.to_bits());
    }
    let (c, e) = with_bound(x);
    let bound = one(c, 1., 2., e);
    // The witnessed error is one, greater than every subnormal radius.
    assert_eq!(
        bound[1].view().reason(),
        if units < 0 {
            "BoundInapplicable(hypothesis)"
        } else {
            "BoundExceeded"
        }
    );
    let w = scan();
    let mut c = continuous(vec![Check::EmpiricalScreen {
        calibration: calibrated(&w, 0.),
        joint: true,
    }]);
    c.candidate_dtype = "float32".into();
    let p = Policy::new("fit", 1, vec![Output::Continuous(c)]).unwrap();
    let mut e = Evidence::new(run(), "a");
    e.tier_p_attested = Some(true);
    e.magnitude = Some(Magnitudes {
        n: 1,
        values: vec![x],
        in_scope: true,
    });
    let y = Observation::native(
        run(),
        "a",
        Tensor::new("float32", vec![1], 1f32.to_le_bytes().to_vec()),
    );
    let g = check(
        &[obs("a", 1.)],
        &[y],
        &p,
        &w,
        &Context {
            run: run(),
            evidence: vec![e],
        },
    )
    .unwrap();
    // Here the error is zero, so every nonnegative magnitude suffices.
    assert_eq!(
        g[0].view().reason(),
        if units < 0 {
            "NoCalibratedPolicyForScope"
        } else {
            "Validated"
        }
    );
}

#[test]
fn subnormal_checks_match_signed_fraction_bits_in_current_mode() {
    eprintln!(
        "FPCR switching not checked in the repository: it needs an unsafe register wrapper that only mf-os may hold, and mf-check may not depend on mf-os"
    );
    const SIGN: u64 = 1 << 63;
    const MAX: u64 = (1 << 52) - 1;
    let words = [0, SIGN, 1, SIGN | 1, 2, SIGN | 2, MAX, SIGN | MAX];
    for a in words {
        let x = f64::from_bits(a);
        let left = subnormal_units(a);
        check_subnormal_sign(x, left);
        for b in words {
            let y = f64::from_bits(b);
            let right = subnormal_units(b);
            let mut w = work();
            w.population
                .insert("sigma".into(), Population::Bounds(vec![x, y]));
            assert_eq!(
                tier_p_threshold(&calibrated(&w, 1.), &w).is_err(),
                left > right
            );
            w.population.insert("sigma".into(), Population::Number(x));
            let record = calibrated(&w, 1.);
            w.population.insert("sigma".into(), Population::Number(y));
            assert_eq!(tier_p_threshold(&record, &w).is_err(), left != right);
        }
    }
}

#[test]
fn sigma_requires_numeric_ordered_values() {
    for sigma in [
        Population::Categories(vec!["normal".into()]),
        Population::Number(f64::INFINITY),
        Population::Bounds(vec![1., 0.]),
        Population::Bounds(vec![f64::NAN, 1.]),
    ] {
        let mut w = work();
        w.population.insert("sigma".into(), sigma);
        let c = continuous(vec![Check::EmpiricalScreen {
            calibration: calibrated(&w, 0.),
            joint: false,
        }]);
        let mut e = Evidence::new(run(), "a");
        e.tier_p_attested = Some(true);
        let p = Policy::new("v", 1, vec![Output::Continuous(c)]).unwrap();
        let x = [obs("a", 1.)];
        let g = check(
            &x,
            &x,
            &p,
            &w,
            &Context {
                run: run(),
                evidence: vec![e],
            },
        )
        .unwrap();
        assert_eq!(g[0].view().reason(), "NoCalibratedPolicyForScope");
        assert!(tier_p_threshold(&calibrated(&w, 0.), &w).is_err());
    }
}

#[test]
fn mps_bounds_neither_prove_nor_refute() {
    for (dtype, bytes) in [
        ("float32", 2f32.to_le_bytes().to_vec()),
        ("bfloat16", 0x4000u16.to_le_bytes().to_vec()),
    ] {
        for radius in [0.5, 1.] {
            let (mut c, mut e) = with_bound(radius);
            c.candidate_dtype = dtype.into();
            let words = Tensor::new(dtype, vec![1], bytes.clone());
            e.witness.as_mut().unwrap().words = words.clone();
            let w = Workload {
                device: "mps".into(),
                dtype: dtype.into(),
                ..work()
            };
            let p = Policy::new("v", 1, vec![Output::Continuous(c)]).unwrap();
            let g = check(
                &[obs("a", 1.)],
                &[Observation::native(run(), "a", words)],
                &p,
                &w,
                &Context {
                    run: run(),
                    evidence: vec![e],
                },
            )
            .unwrap();
            assert_eq!(g[1].view().reason(), "BoundInapplicable(hypothesis)");
            assert_eq!(g[0].view().reason(), "ScheduleNotIdentified");
            assert_eq!(consume(&g, g.required()).status(), "Unknown");
        }
    }
}

#[test]
fn unsupported_output_dtypes_are_refused_at_freeze() {
    for dtype in [
        "torch.float8_e4m3fn",
        "ml_dtypes.float8_e5m2",
        "f8_e4m3",
        "f8_e5m2",
        "mxfp8",
        "nvfp8",
        " float8_e4m3fn",
        " FP8 ",
        "F8_E5M2",
    ] {
        for reference in [true, false] {
            let Output::Continuous(mut c) = target("a") else {
                unreachable!()
            };
            if reference {
                c.reference_dtype = dtype.into()
            } else {
                c.candidate_dtype = dtype.into()
            }
            assert_eq!(
                Policy::new("v", 1, vec![Output::Continuous(c)])
                    .unwrap_err()
                    .code
                    .get(),
                4014
            );
        }
    }
    let Output::Continuous(mut c) = target("a") else {
        unreachable!()
    };
    c.candidate_dtype = "unrecognized".into();
    assert!(Policy::new("v", 1, vec![Output::Continuous(c)]).is_err());
}

#[test]
fn document_bytes_bind_each_side_even_when_structure_is_invalid() {
    let p = Policy::new("v", 1, vec![target("a"), target("b")]).unwrap();
    let group = |x, y| {
        let doc = |byte| Observation {
            run: run(),
            output: "a".into(),
            data: Data::Document(vec![byte]),
        };
        check(
            &[doc(x), obs("b", 1.)],
            &[doc(y), obs("b", 1.)],
            &p,
            &work(),
            &ctx(),
        )
        .unwrap()
    };
    let first = group(0, 0);
    assert_eq!(first[0].view().reason(), "ReferenceInvalid");
    for other in [group(1, 0), group(0, 1)] {
        assert_ne!(
            first[1].view().continuous_binding().unwrap().0,
            other[1].view().continuous_binding().unwrap().0
        );
        assert_eq!(
            consume(&other[1..], first.required()).requirements()[1].reason(),
            "ConflictingReceipts"
        );
    }
}

fn attention_group(schedule: bool) -> Group {
    let w = Workload {
        op: "attention".into(),
        implementation: "impls.attn_online".into(),
        dtype: "float32".into(),
        t: if schedule { 32 } else { 64 },
        d: if schedule { 16 } else { 8 },
        c: 8,
        population: [
            ("sigma".into(), Population::Number(1.)),
            ("dist".into(), Population::Categories(vec!["normal".into()])),
        ]
        .into(),
        ..work()
    };
    let mut c = continuous(vec![
        Check::ScheduleConformance {
            schedule: "s".into(),
        },
        Check::EmpiricalScreen {
            calibration: calibrated(&w, 0.),
            joint: true,
        },
    ]);
    c.candidate_dtype = w.dtype.clone();
    let p = Policy::new("attention", 1, vec![Output::Continuous(c)]).unwrap();
    let y = if schedule { 2f32 } else { 1f32 };
    let words = Tensor::new("float32", vec![1], y.to_le_bytes().to_vec());
    let mut e = Evidence::new(run(), "a");
    if schedule {
        e.schedule = Some(Replay {
            id: "s".into(),
            words: words.clone(),
        });
        e.witness = Some(Replay {
            id: "observed".into(),
            words: words.clone(),
        });
    }
    e.tier_p_attested = Some(true);
    e.magnitude = Some(Magnitudes {
        n: 1,
        values: vec![1.],
        in_scope: true,
    });
    check(
        &[obs("a", 1.)],
        &[Observation::native(run(), "a", words)],
        &p,
        &w,
        &Context {
            run: run(),
            evidence: vec![e],
        },
    )
    .unwrap()
}

#[test]
fn required_checks_are_independent_of_emitted_checks() {
    let schedule = [("a", "ScheduleConformance")];
    let screen = [("a", "EmpiricalScreen")];
    let f4a = attention_group(false);
    assert_eq!(f4a.len(), 2);
    assert_eq!(f4a[0].view().reason(), "ScheduleNotIdentified");
    assert_eq!(
        consume(&f4a, &f4a.required().select(&screen).unwrap()).status(),
        "Pass"
    );
    let n1 = attention_group(true);
    assert_eq!(n1[0].view().reason(), "ExactReplay");
    assert_eq!(n1[1].view().reason(), "ThresholdExceeded");
    let only_replay = n1.required().select(&schedule).unwrap();
    assert_eq!(consume(&n1, &only_replay).status(), "Pass");
    assert_eq!(
        consume(&n1, &n1.required().select(&screen).unwrap()).status(),
        "Fail"
    );
    assert_eq!(consume(&n1[1..], &only_replay).status(), "Unknown");
    assert_eq!(
        consume(&n1, &n1.required().select(&[]).unwrap()).status(),
        "Unknown"
    );
    assert!(
        n1.required()
            .select(&[("bogus", "EmpiricalScreen")])
            .is_err()
    );
    assert!(n1.required().select(&[("a", "coupled-replay")]).is_err());
    assert!(n1.required().select(&[schedule[0], schedule[0]]).is_err());
    let p = Policy::new("v", 1, vec![target("a"), target("b")]).unwrap();
    let x = [obs("a", 1.), obs("b", 1.)];
    let g = check(&x, &x, &p, &work(), &ctx()).unwrap();
    let partial = g.required().select(&[("a", "AccuracyTarget")]).unwrap();
    assert_eq!(consume(&g, &partial).status(), "Unknown");
}

#[test]
fn rational_target_separates_one_tenth_from_binary64() {
    let compare = |target| {
        let mut e = Evidence::new(run(), "a");
        e.witness = Some(Replay {
            id: "seen".into(),
            words: tensor(0.1),
        });
        one(continuous(vec![target]), 0., 0.1, e)
    };
    let rational =
        |p: &str, q: &str| Check::rational_accuracy_target(Metric::AbsoluteL2, p, q, "units");
    let binary = compare(Check::AccuracyTarget {
        metric: Metric::AbsoluteL2,
        threshold: 0.1,
        units: "units".into(),
    });
    let tenth = compare(rational("1", "10"));
    assert_eq!(consume(&binary, binary.required()).status(), "Pass");
    assert_eq!(consume(&tenth, tenth.required()).status(), "Fail");
    assert_eq!(consume(&binary, tenth.required()).status(), "Unknown");
    let huge = compare(rational(
        &format!("1{}", "0".repeat(70)),
        &format!("1{}", "0".repeat(71)),
    ));
    assert_eq!(huge[0].view().status(), "Disproven");
    for target in [
        rational("1", "0"),
        rational("-1", "10"),
        rational("1", "-10"),
        rational("NaN", "1"),
        Check::AccuracyTarget {
            metric: Metric::AbsoluteL2,
            threshold: f64::INFINITY,
            units: "units".into(),
        },
    ] {
        let g = compare(target);
        assert_eq!(g[0].view().reason(), "InvalidPolicy");
        assert_eq!(g[0].view().status(), "Inconclusive");
    }
    let g = one(
        continuous(vec![Check::rational_accuracy_target(
            Metric::RelativeL2,
            1,
            10,
            "ratio",
        )]),
        10.,
        11.,
        Evidence::new(run(), "a"),
    );
    assert_eq!(g[0].view().status(), "EmpiricallyValidated");
}

#[test]
fn replay_witness_names_the_replay_and_only_a_refutation() {
    let (mut c, mut e) = with_bound(1.);
    e.witness = None;
    e.schedule = Some(Replay {
        id: "schedule".into(),
        words: tensor(1.),
    });
    let g = one(c.clone(), 1., 2., e.clone());
    assert_eq!(g[0].view().witness(), Some("schedule"));
    assert_eq!(g[1].view().witness(), None);
    c.checks.pop();
    let g = one(c, 1., 1., e);
    assert_eq!(g[0].view().witness(), None);
    let g = attention_group(true);
    assert_eq!(g[0].view().witness(), None);
    assert_eq!(g[1].view().witness(), Some("observed"));
    let p = Policy::new("v", 1, vec![target("a")]).unwrap();
    let structural = check(
        &[obs("a", 1.)],
        &[obs("a", f64::INFINITY)],
        &p,
        &work(),
        &ctx(),
    )
    .unwrap();
    assert_ne!(structural[0].view().witness().unwrap(), run().input);
}

#[test]
fn dispositions_and_witness_survive_delivery() {
    let g = attention_group(true);
    for r in g.iter() {
        let d = r.view().evidence();
        assert_eq!(d.replay, Disposition::Pass);
        assert_eq!(d.bound, Disposition::Missing);
        assert_eq!(d.screen_w1, Disposition::Fail);
        assert_eq!(d.screen_w2, Disposition::Fail);
        assert_eq!(d.target, Disposition::NotRequested);
    }
    let decision = consume(&g, g.required());
    let member = decision.requirements()[1].members().next().unwrap();
    assert_eq!(member.evidence(), g[1].view().evidence());
    let record = member.witness_record().unwrap();
    assert_eq!(record.input, "case");
    assert_eq!(record.output_index, None);
    assert_eq!(record.id, "observed");
    assert!(matches!(record.observed, Data::Native { .. }));
    assert!(g[0].view().witness_record().is_none());

    let (mut c, e) = with_bound(0.5);
    c.checks.push(Check::AccuracyTarget {
        metric: Metric::AbsoluteL2,
        threshold: 1.,
        units: "units".into(),
    });
    let g = one(c, 1., 2., e);
    let d = g[0].view().evidence();
    assert_eq!(d.replay, Disposition::Missing);
    assert_eq!(d.bound, Disposition::Fail);
    assert_eq!(d.target, Disposition::Pass);
    assert_eq!(d.screen_w1, Disposition::NotRequested);
    assert_eq!(d.screen_w2, Disposition::NotRequested);
    assert_eq!(g[0].view().witness(), Some("witness"));
    assert_eq!(g[2].view().witness(), None);
}

#[test]
fn replay_bound_warning_survives_schedule_only_delivery() {
    let (mut c, mut e) = with_bound(0.5);
    c.checks.pop();
    e.schedule = Some(Replay {
        id: "schedule".into(),
        words: tensor(2.),
    });
    let g = one(c, 1., 2., e);
    assert_eq!(g[0].view().reason(), "ExactReplay");
    assert_eq!(g[0].view().status(), "Proven");
    assert_eq!(g.warnings().len(), 1);
    assert_eq!(g[0].warning(), Some(g.warnings()[0].as_str()));
    let d = consume(&g, g.required());
    assert_eq!(d.status(), "Pass");
    assert_eq!(
        d.requirements()[0].members().next().unwrap().warning(),
        g[0].warning()
    );
    assert_eq!(g[0].view().witness(), None);
}

#[test]
fn scan_scalar_population_requires_finite_values() {
    let mut w = scan();
    w.population.insert("decay".into(), Population::Number(0.8));
    assert!(scope_check(&w, Oracle::Magnitude).is_ok());
    for dist in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        w.population.insert("dist".into(), Population::Number(dist));
        assert!(scope_check(&w, Oracle::Magnitude).is_err());
    }
}

#[test]
fn selection_preserves_discrete_coverage() {
    let p = Policy::new(
        "mixed",
        1,
        vec![target("b"), Output::Discrete(discrete("tokens", "exact"))],
    )
    .unwrap();
    let x = [obs("b", 1.), token(1)];
    let g = check(&x, &x, &p, &work(), &ctx()).unwrap();
    assert_eq!(consume(&g, g.required()).status(), "Pass");
    let partial = g.required().select(&[("b", "AccuracyTarget")]).unwrap();
    assert_eq!(consume(&g[..1], &partial).status(), "Unknown");
}

#[test]
fn zero_numerator_still_requires_a_positive_denominator() {
    for q in [-3, -1, 0, 1] {
        let c = continuous(vec![Check::rational_accuracy_target(
            Metric::AbsoluteL2,
            0,
            q,
            "units",
        )]);
        let g = one(c, 1., 1., Evidence::new(run(), "a"));
        if q <= 0 {
            assert_eq!(g[0].view().reason(), "InvalidPolicy");
        } else {
            assert_eq!(consume(&g, g.required()).status(), "Pass");
        }
    }
}

#[test]
fn discrete_witness_identifies_the_replayed_snapshot() {
    let p = Policy::new(
        "mixed",
        1,
        vec![target("b"), Output::Discrete(discrete("tokens", "exact"))],
    )
    .unwrap();
    for value in [0, 2, 1 << 53] {
        let g = check(
            &[obs("b", 1.), token(1)],
            &[obs("b", 1.), token(value)],
            &p,
            &work(),
            &ctx(),
        )
        .unwrap();
        let view = g[1].view();
        let (shared, own) = view.discrete_snapshot().unwrap();
        let id = format!("a:{shared}:{}", own[0].1);
        assert_eq!(view.witness(), Some(id.as_str()));
        assert_eq!(view.witness_record().unwrap().id, id);
    }
}

#[test]
fn witness_keeps_declared_output_ordinal() {
    let p = Policy::new("mixed", 1, vec![target("b"), target("a")]).unwrap();
    let g = check(
        &[obs("b", 1.), obs("a", 1.)],
        &[obs("b", 1.), obs("a", f64::INFINITY)],
        &p,
        &work(),
        &ctx(),
    )
    .unwrap();
    assert_eq!(g[1].view().witness_record().unwrap().output_ordinal, 1);
}

#[test]
fn invalid_reference_has_no_witness() {
    for reference in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let (c, e) = with_bound(0.);
        let g = one(c, reference, 2., e);
        for receipt in g.iter() {
            let view = receipt.view();
            assert_eq!(view.reason(), "ReferenceInvalid");
            assert!(view.witness().is_none());
            assert!(view.witness_record().is_none());
        }
    }
}

#[test]
fn tier_w_checks_device_type_before_deciding_either_check() {
    let mut errors = Vec::new();
    for (dtype, bytes) in [
        ("float32", 2f32.to_le_bytes().to_vec()),
        ("bfloat16", 0x4000u16.to_le_bytes().to_vec()),
        ("float64", 2f64.to_le_bytes().to_vec()),
    ] {
        let words = Tensor::new(dtype, vec![1], bytes);
        for radius in [0., 0.5, 1., 2.] {
            let (mut c, mut e) = with_bound(radius);
            c.candidate_dtype = dtype.into();
            e.witness.as_mut().unwrap().words = words.clone();
            let p = Policy::new("v", 1, vec![Output::Continuous(c)]).unwrap();
            let context = Context {
                run: run(),
                evidence: vec![e],
            };
            for device in [
                "mps",
                "MPS:0",
                "mps:0",
                " MPS ",
                " mPs:12 ",
                "",
                "   ",
                ":0",
                "unknown",
                "unknown:1",
                "cpu:",
                "cpu:-1",
                "cpu:1:2",
                "cpu:one",
                "cpu",
                " CPU:0 ",
                "cPu:12",
            ] {
                let w = Workload {
                    device: device.into(),
                    dtype: dtype.into(),
                    ..work()
                };
                let g = check(
                    &[obs("a", 1.)],
                    &[Observation::native(run(), "a", words.clone())],
                    &p,
                    &w,
                    &context,
                )
                .unwrap();
                let allowed = matches!(device, "cpu" | " CPU:0 " | "cPu:12")
                    || (dtype == "float64"
                        && device.trim().to_ascii_lowercase().starts_with("mps"));
                let expected = match (allowed, radius < 1.) {
                    (true, true) => ("BoundExceeded", "BoundExceeded", "Fail"),
                    (true, false) => ("ScheduleNotIdentified", "WithinBound", "Unknown"),
                    (false, _) => (
                        "ScheduleNotIdentified",
                        "BoundInapplicable(hypothesis)",
                        "Unknown",
                    ),
                };
                let got = (
                    g[0].view().reason(),
                    g[1].view().reason(),
                    consume(&g, g.required()).status(),
                );
                if got != expected {
                    errors.push(format!(
                        "{device:?} {dtype} radius {radius} got {got:?}, expected {expected:?}"
                    ));
                }
            }
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

fn screen_group(reference: f64, candidate: f64, joint: bool, attested: Option<bool>) -> Group {
    let c = continuous(vec![Check::EmpiricalScreen {
        calibration: calibrated(&work(), 0.),
        joint,
    }]);
    let mut e = Evidence::new(run(), "a");
    e.tier_p_attested = attested;
    e.witness = Some(Replay {
        id: "seen".into(),
        words: tensor(candidate),
    });
    one(c, reference, candidate, e)
}

#[test]
fn screen_only_requires_consumer_acceptance_for_pass_and_fail() {
    for (candidate, local, vote) in [
        (2., "Disproven", "Fail"),
        (1., "EmpiricallyValidated", "Pass"),
    ] {
        let g = screen_group(1., candidate, false, Some(true));
        assert_eq!(g[0].view().scope(), "screen-only");
        let select = |scopes: &[&str]| {
            g.required()
                .select_with_scopes(&[("a", "EmpiricalScreen", scopes)])
                .unwrap()
        };
        for scopes in [&["joint"][..], &["joint-empirical"][..], &[]] {
            let decision = consume(&g, &select(scopes));
            assert_eq!(decision.status(), "Unknown");
            let result = &decision.requirements()[0];
            assert!(result.reason().starts_with("ScopeInsufficient("));
            let retained = result.members().next().unwrap();
            assert_eq!(retained.status(), local);
            assert_eq!(retained.reason(), g[0].view().reason());
        }
        for scopes in [&["screen-only"][..], &["joint", "screen-only"][..]] {
            assert_eq!(consume(&g, &select(scopes)).status(), vote);
        }
        assert_eq!(consume(&g, g.required()).status(), vote);
    }
}

#[test]
fn consumer_scopes_are_per_check_and_preserve_identity_and_coverage() {
    let g = attention_group(true);
    let schedule = ("a", "ScheduleConformance", &["exact-replay"][..]);
    let screen = ("a", "EmpiricalScreen", &["screen-only"][..]);
    let req = g
        .required()
        .select_with_scopes(&[screen, schedule])
        .unwrap();
    let results = consume(&g, &req);
    assert_eq!(results.status(), "Unknown");
    assert_eq!(results.requirements()[0].status(), "Pass");
    assert_eq!(results.requirements()[1].status(), "Unknown");
    assert_eq!(consume(&attention_group(false), &req).status(), "Unknown");
    assert!(g.required().select_with_scopes(&[screen, screen]).is_err());
    assert!(
        g.required()
            .select_with_scopes(&[("b", "EmpiricalScreen", &["joint"])])
            .is_err()
    );
    assert!(
        g.required()
            .select_with_scopes(&[("a", "coupled-replay", &["exact"])])
            .is_err()
    );
    let p = Policy::new(
        "mixed",
        1,
        vec![target("b"), Output::Discrete(discrete("tokens", "exact"))],
    )
    .unwrap();
    let x = [obs("b", 1.), token(1)];
    let mixed = check(&x, &x, &p, &work(), &ctx()).unwrap();
    let accuracy = ("b", "AccuracyTarget", &["tested-inputs"][..]);
    let only = mixed.required().select_with_scopes(&[accuracy]).unwrap();
    assert_eq!(consume(&mixed, &only).status(), "Unknown");
    let both = mixed
        .required()
        .select_with_scopes(&[accuracy, ("a", "tokens", &["certified-uncertainty"])])
        .unwrap();
    assert_eq!(consume(&mixed, &both).status(), "Unknown");
    let (c, e) = with_bound(0.);
    let mismatch = one(c, 1., 2., e);
    let replay = mismatch.required().select_with_scopes(&[schedule]).unwrap();
    assert_eq!(consume(&mismatch, &replay).status(), "Unknown");
    let (c, e) = with_bound(1.);
    let changed = one(c, 1., 2., e);
    assert_eq!(
        consume(&changed, &replay).requirements()[0].reason(),
        "ConflictingReceipts"
    );
}

#[test]
fn zero_norm_does_not_record_a_screen_failure() {
    for joint in [true, false] {
        for attested in [Some(true), Some(false), None] {
            for (reference, candidate) in [(0., 0.), (-0., 2.)] {
                let g = screen_group(reference, candidate, joint, attested);
                let r = g[0].view();
                assert_eq!(r.reason(), "ZeroNormNoBound");
                assert_eq!(r.status(), "Inconclusive");
                assert!(r.witness_record().is_none());
                assert_eq!(r.evidence().screen_w1, Disposition::NotEvaluated);
                assert_eq!(
                    r.evidence().screen_w2,
                    if joint {
                        Disposition::NotEvaluated
                    } else {
                        Disposition::NotRequested
                    }
                );
            }
        }
    }
}

#[test]
fn witness_uses_first_violating_flat_element() {
    for (shape, values, mask, radii, expected) in [
        (vec![2], vec![4., 5.], None, vec![0., 0.5], 1),
        (
            vec![2, 2],
            vec![9., 4., 5., 7.],
            Some(vec![0, 1, 1, 1]),
            vec![0.; 4],
            2,
        ),
        (vec![2, 2], vec![4., 4., 4., 5.], None, vec![0.; 4], 3),
    ] {
        let native = |values: Vec<f64>| {
            Tensor::new(
                "float64",
                shape.clone(),
                values
                    .into_iter()
                    .flat_map(f64::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
        };
        let observation = |tensor| Observation {
            run: run(),
            output: "a".into(),
            data: Data::Native {
                tensor,
                mask: mask.clone().map(|m| Tensor::new("bool", shape.clone(), m)),
            },
        };
        let reference = native(vec![4.; values.len()]);
        let candidate = native(values);
        let (mut c, mut e) = with_bound(0.);
        c.shape = shape.clone();
        e.bound.as_mut().unwrap().radii = radii;
        e.witness.as_mut().unwrap().words = candidate.clone();
        let p = Policy::new("bounds", 1, vec![Output::Continuous(c)]).unwrap();
        let first_active = mask
            .as_ref()
            .map_or(0, |m| m.iter().position(|&x| x != 0).unwrap());
        for replay in [None, Some(expected), Some(first_active)] {
            e.schedule = replay.map(|index| {
                let mut values = vec![4.; shape.iter().product::<usize>()];
                values[index] = 3.;
                Replay {
                    id: "schedule".into(),
                    words: native(values),
                }
            });
            let g = check(
                &[observation(reference.clone())],
                &[observation(candidate.clone())],
                &p,
                &work(),
                &Context {
                    run: run(),
                    evidence: vec![e.clone()],
                },
            )
            .unwrap();
            assert_eq!(
                g[0].view().reason(),
                if replay.is_some() {
                    "ReplayDiffers"
                } else {
                    "BoundExceeded"
                }
            );
            assert_eq!(g[1].view().reason(), "BoundExceeded");
            assert_eq!(
                g[0].view().witness_record().unwrap().output_index,
                Some(replay.unwrap_or(expected))
            );
            assert_eq!(
                g[1].view().witness_record().unwrap().output_index,
                Some(expected)
            );
        }
    }
}

fn all_checks() -> (Continuous, Evidence) {
    let (mut c, mut e) = with_bound(0.);
    c.checks.extend([
        Check::EmpiricalScreen {
            calibration: calibrated(&work(), 0.),
            joint: false,
        },
        Check::AccuracyTarget {
            metric: Metric::AbsoluteL2,
            threshold: 0.,
            units: "units".into(),
        },
    ]);
    e.tier_p_attested = Some(true);
    (c, e)
}

fn assert_scope_insufficient(g: &Group, i: usize, accepted: &[&str]) {
    let r = g[i].view();
    let req = g
        .required()
        .select_with_scopes(&[(r.output(), r.check(), accepted)])
        .unwrap();
    let result = consume(g, &req);
    assert_eq!(result.status(), "Unknown", "{} {accepted:?}", r.check());
    let q = &result.requirements()[0];
    assert!(
        q.reason().starts_with("ScopeInsufficient("),
        "{}",
        q.reason()
    );
    let local = q.members().next().unwrap();
    assert_eq!(local.status(), r.status());
    assert_eq!(local.reason(), r.reason());
    assert_eq!(local.scope(), r.scope());
}

#[test]
fn no_requirement_accepts_the_reserved_scope() {
    let (c, e) = all_checks();
    let g = one(c, 1., 2., e);
    let p = Policy::new("d", 1, vec![Output::Discrete(discrete("tokens", "exact"))]).unwrap();
    let d = check(&[token(1)], &[token(2)], &p, &work(), &ctx()).unwrap();
    for group in [&g, &d] {
        for receipt in group.iter() {
            let v = receipt.view();
            for scopes in [&["none"][..], &["none", v.scope()], &[v.scope(), "none"]] {
                assert!(
                    group
                        .required()
                        .select_with_scopes(&[("a", v.check(), scopes)])
                        .is_err(),
                    "{} {scopes:?}",
                    v.check()
                );
            }
        }
    }
}

#[test]
fn scope_none_preserves_local_reasons_on_every_check() {
    let (c, e) = all_checks();
    let p = Policy::new("v", 1, vec![Output::Continuous(c.clone())]).unwrap();
    let empty = check(
        &[masked(tensor(1.), 0)],
        &[masked(tensor(2.), 0)],
        &p,
        &work(),
        &ctx(),
    )
    .unwrap();
    for (g, why) in [
        (one(c.clone(), f64::NAN, 2., e), "ReferenceInvalid"),
        (empty, "NoObservations"),
    ] {
        assert_eq!(g.len(), 4);
        for (i, receipt) in g.iter().enumerate() {
            assert_eq!(receipt.view().scope(), "none");
            assert_eq!(receipt.view().reason(), why);
            assert_scope_insufficient(
                &g,
                i,
                &[
                    "exact-replay",
                    "certified-bound",
                    "screen-only",
                    "tested-inputs",
                ],
            );
        }
    }
    let g = one(c, 1., 1., Evidence::new(run(), "a"));
    assert_eq!(g[0].view().reason(), "ScheduleNotIdentified");
    assert_scope_insufficient(&g, 0, &["exact-replay", "certified-bound"]);
}

#[test]
fn consumer_scopes_filter_every_continuous_check() {
    for y in [1., 2.] {
        let (c, mut e) = all_checks();
        e.schedule = Some(Replay {
            id: "schedule".into(),
            words: tensor(1.),
        });
        let g = one(c, 1., y, e);
        assert_eq!(g.len(), 4);
        for (i, receipt) in g.iter().enumerate() {
            let v = receipt.view();
            let selected = g
                .required()
                .select_with_scopes(&[("a", v.check(), &[v.scope()])])
                .unwrap();
            assert_eq!(
                consume(&g, &selected).status(),
                if y == 1. { "Pass" } else { "Fail" }
            );
            assert_scope_insufficient(&g, i, &[]);
            let wrong = if v.scope() == "tested-inputs" {
                "certified-bound"
            } else {
                "tested-inputs"
            };
            assert_scope_insufficient(&g, i, &[wrong]);
        }
    }
}

#[test]
fn mps_checks_workload_and_candidate_dtypes_independently() {
    for (dtype, bytes) in [
        ("float32", 2f32.to_le_bytes().to_vec()),
        ("bfloat16", 0x4000u16.to_le_bytes().to_vec()),
        ("float64", 2f64.to_le_bytes().to_vec()),
    ] {
        for declared in [
            "float64", "float32", "bfloat16", "f32", "bf16", " F32 ", "Bf16",
        ] {
            if dtype == "float64" && declared == "float64" {
                continue;
            }
            for radius in [0., 1.] {
                let (mut c, mut e) = all_checks();
                c.candidate_dtype = dtype.into();
                e.bound.as_mut().unwrap().radii[0] = radius;
                let words = Tensor::new(dtype, vec![1], bytes.clone());
                e.witness.as_mut().unwrap().words = words.clone();
                let p = Policy::new("mixed", 1, vec![Output::Continuous(c)]).unwrap();
                let w = Workload {
                    device: " Mps:0 ".into(),
                    dtype: declared.into(),
                    ..work()
                };
                let g = check(
                    &[obs("a", 1.)],
                    &[Observation::native(run(), "a", words)],
                    &p,
                    &w,
                    &Context {
                        run: run(),
                        evidence: vec![e],
                    },
                )
                .unwrap();
                assert_eq!(
                    g[0].view().reason(),
                    "ScheduleNotIdentified",
                    "{declared} {dtype}"
                );
                assert_eq!(
                    g[1].view().reason(),
                    "BoundInapplicable(hypothesis)",
                    "{declared} {dtype}"
                );
                for r in g.iter() {
                    assert_eq!(r.view().evidence().bound, Disposition::Inconclusive);
                }
            }
        }
    }
}

fn cube(values: [f64; 8]) -> Tensor {
    Tensor::new(
        "float64",
        vec![2, 2, 2],
        values
            .into_iter()
            .flat_map(f64::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}

fn cube_observation(tensor: Tensor, mask: Option<[u8; 8]>) -> Observation {
    Observation {
        run: run(),
        output: "a".into(),
        data: Data::Native {
            tensor,
            mask: mask.map(|m| Tensor::new("bool", vec![2, 2, 2], m.to_vec())),
        },
    }
}

fn cube_group(r: Observation, y: Observation, expect_nonfinite: bool) -> Group {
    let (mut c, mut e) = all_checks();
    c.shape = vec![2, 2, 2];
    c.expect_nonfinite = expect_nonfinite;
    e.bound.as_mut().unwrap().radii = vec![0.; 8];
    let Data::Native { tensor, .. } = &y.data else {
        unreachable!()
    };
    e.witness.as_mut().unwrap().words = tensor.clone();
    let p = Policy::new("cube", 1, vec![Output::Continuous(c)]).unwrap();
    check(
        &[r],
        &[y],
        &p,
        &work(),
        &Context {
            run: run(),
            evidence: vec![e],
        },
    )
    .unwrap()
}

fn assert_position(view: ReceiptView<'_>, expected: Option<usize>) {
    let witness = view.witness_record().unwrap();
    assert_eq!(view.witness(), Some(witness.id.as_str()));
    assert_eq!(
        witness.output_index,
        expected,
        "{} {}",
        view.check(),
        view.reason()
    );
}

#[test]
fn every_structural_witness_uses_the_first_active_defect() {
    for i in 0..8 {
        for masked in [false, true] {
            for (why, reference, candidate) in [
                ("NonFiniteCandidate", 1., f64::NAN),
                ("NonFiniteCandidate", 1., f64::NEG_INFINITY),
                ("NonFiniteMismatch", f64::INFINITY, f64::NEG_INFINITY),
                ("NonFiniteMismatch", f64::NAN, 1.),
                ("MaskMismatch", 1., 1.),
            ] {
                let mut r = [1.; 8];
                let mut y = [1.; 8];
                let mut mask = [1; 8];
                if masked {
                    mask[..i].fill(0);
                    y[..i].fill(f64::INFINITY);
                }
                r[i..].fill(reference);
                y[i..].fill(candidate);
                let mut other = mask;
                if why == "MaskMismatch" {
                    other[i..].fill(0);
                }
                let g = cube_group(
                    cube_observation(cube(r), masked.then_some(mask)),
                    cube_observation(cube(y), Some(other)),
                    true,
                );
                assert_eq!(g.len(), 4);
                for receipt in g.iter() {
                    assert_eq!(receipt.view().reason(), format!("Structural({why})"));
                    assert_position(receipt.view(), Some(i));
                }
            }
        }
    }
}

#[test]
fn element_bounds_and_whole_output_norms_are_distinct() {
    for i in 0..8 {
        for masked in [false, true] {
            let mut y = [1.; 8];
            y[i..].fill(2.);
            let mut m = [1; 8];
            m[..i].fill(0);
            let mask = masked.then_some(m);
            let g = cube_group(
                cube_observation(cube([1.; 8]), mask),
                cube_observation(cube(y), mask),
                false,
            );
            for (j, r) in g.iter().enumerate() {
                assert_eq!(r.view().status(), "Disproven");
                assert_position(r.view(), (j < 2).then_some(i));
            }
        }
    }
}

#[test]
fn structural_shape_and_type_failures_have_no_element() {
    for y in [
        tensor(1.),
        Tensor::new("float32", vec![2, 2, 2], vec![0; 32]),
    ] {
        let g = cube_group(
            cube_observation(cube([1.; 8]), None),
            cube_observation(y, None),
            false,
        );
        for receipt in g.iter() {
            assert_eq!(receipt.view().scope(), "structural");
            assert_position(receipt.view(), None);
        }
    }
}

fn wire_shape(dims: &[u8]) -> Vec<u8> {
    frame(
        b'l',
        &dims
            .iter()
            .flat_map(|d| frame(b'i', &[*d]))
            .collect::<Vec<_>>(),
    )
}

fn wire_tensor(dtype: &str, dims: &[u8], bytes: &[u8]) -> Vec<u8> {
    frame(
        b't',
        &[
            frame(b's', dtype.as_bytes()),
            wire_shape(dims),
            frame(b'y', bytes),
        ]
        .concat(),
    )
}

fn ids_group(
    check_name: &str,
    dims: &[u8],
    reference: &[u8],
    candidate: &[u8],
    fields: Vec<Vec<u8>>,
) -> Group {
    let mut d = discrete(check_name, "exact");
    d.declaration = frame(
        b'm',
        &[
            field("dtype", frame(b's', b"uint8")),
            field("shape", wire_shape(dims)),
        ]
        .concat(),
    );
    let p = Policy::new("ids", 1, vec![Output::Discrete(d)]).unwrap();
    let observation = |values: &[u8]| Observation {
        run: run(),
        output: "a".into(),
        data: Data::Document(wire_tensor("uint8", dims, values)),
    };
    let mut e = Evidence::new(run(), "a");
    e.records = fields.into_iter().map(|f| frame(b'm', &f)).collect();
    check(
        &[observation(reference)],
        &[observation(candidate)],
        &p,
        &work(),
        &Context {
            run: run(),
            evidence: vec![e],
        },
    )
    .unwrap()
}

#[test]
fn discrete_witness_locates_the_first_disallowed_token() {
    for i in 0..8 {
        let mut y = [1; 8];
        y[i..].fill(2);
        let g = ids_group("tokens", &[2, 2, 2], &[1; 8], &y, vec![]);
        assert_eq!(g[0].view().reason(), "exact");
        assert_position(g[0].view(), Some(i));
        let mut margins = [0; 8];
        margins[i..].fill(1);
        let g = ids_group(
            "tokens",
            &[2, 2, 2],
            &[1; 8],
            &[2; 8],
            vec![
                field("input_tol", frame(b'i', &[0])),
                field("margin", wire_tensor("uint8", &[2, 2, 2], &margins)),
            ],
        );
        assert_eq!(g[0].view().reason(), "Discrete");
        assert_position(g[0].view(), Some(i));
    }
}

#[test]
fn selection_witness_skips_feasible_rows_and_observes_set_order() {
    let logits = field(
        "ref_logits",
        wire_tensor("uint8", &[2, 3], &[3, 2, 1, 3, 2, 1]),
    );
    let allow = field("allow", frame(b'i', &[0]));
    for (candidate, why, i) in [
        // Both IDs in the second row lose to excluded ID 0. In an
        // unordered row the lower flat index identifies the first failure.
        ([1, 0, 1, 2], "Discrete", 2),
        ([1, 0, 0, 0], "Structural(DuplicateIndex)", 3),
        ([1, 0, 9, 0], "Structural(IndexDomain)", 2),
        ([1, 0, 0, 9], "Structural(IndexDomain)", 3),
    ] {
        let g = ids_group(
            "topk",
            &[2, 2],
            &[0, 1, 0, 1],
            &candidate,
            vec![allow.clone(), logits.clone(), field("k", frame(b'i', &[2]))],
        );
        assert_eq!(g[0].view().reason(), why);
        assert_position(g[0].view(), Some(i));
    }
    let g = ids_group(
        "argmax",
        &[2],
        &[0, 0],
        &[1, 2],
        vec![
            field("allow", wire_tensor("uint8", &[2, 1], &[2, 0])),
            logits,
        ],
    );
    assert_eq!(g[0].view().reason(), "Discrete");
    assert_position(g[0].view(), Some(1));
}

#[test]
fn witness_tracks_the_reported_defect_when_issues_compete() {
    let mut r = [1.; 8];
    let mut y = [1.; 8];
    // The extra infinity is deferred, equal NaN classes are allowed, and
    // the mismatched infinity sign is the first nonfinite mismatch.
    y[1] = f64::INFINITY;
    r[2] = f64::NAN;
    y[2] = f64::from_bits(0xfff8_0000_0000_0001);
    r[4] = f64::INFINITY;
    y[4] = f64::NEG_INFINITY;
    let mut mask = [1; 8];
    mask[7] = 0;
    for (m, why, index) in [
        (None, "Structural(NonFiniteMismatch)", 4),
        (Some(mask), "Structural(MaskMismatch)", 7),
    ] {
        let g = cube_group(
            cube_observation(cube(r), None),
            cube_observation(cube(y), m),
            true,
        );
        for receipt in g.iter() {
            assert_eq!(receipt.view().reason(), why);
            assert_position(receipt.view(), Some(index));
        }
    }
}

#[test]
fn ordered_topk_identifies_the_first_changed_rank() {
    let g = ids_group(
        "topk",
        &[2, 3],
        &[0, 1, 2, 0, 1, 2],
        &[0, 1, 2, 0, 2, 1],
        vec![
            field("allow", frame(b'i', &[0])),
            field(
                "ref_logits",
                wire_tensor("uint8", &[2, 3], &[3, 2, 1, 3, 2, 1]),
            ),
            field("k", frame(b'i', &[3])),
            field("ordered", frame(b'b', &[1])),
        ],
    );
    assert_eq!(g[0].view().reason(), "Discrete");
    assert_position(g[0].view(), Some(4));
}

#[test]
fn discrete_policy_refuses_reserved_scope_at_construction() {
    for kind in ["tokens", "argmax", "topk"] {
        for scopes in [vec!["none"], vec!["none", "exact"], vec!["exact", "none"]] {
            let mut d = discrete(kind, "exact");
            d.accepted_scopes = scopes.into_iter().map(String::from).collect();
            assert!(Policy::new("d", 1, vec![Output::Discrete(d)]).is_err());
        }
    }
}

#[test]
fn mask_witness_uses_exact_bytes() {
    for i in 0..8 {
        for byte in [2, 255] {
            let mut mask = [1; 8];
            mask[i] = byte;
            let g = cube_group(
                cube_observation(cube([1.; 8]), None),
                cube_observation(cube([1.; 8]), Some(mask)),
                false,
            );
            for r in g.iter() {
                assert_eq!(r.view().reason(), "Structural(MaskMismatch)");
                assert_position(r.view(), Some(i));
            }
        }
    }
}

#[test]
fn token_positions_keep_every_native_byte() {
    for (dtype, width) in [
        ("int8", 1),
        ("uint8", 1),
        ("int16", 2),
        ("uint16", 2),
        ("int32", 4),
        ("uint32", 4),
        ("int64", 8),
        ("uint64", 8),
    ] {
        let mut d = discrete("tokens", "exact");
        let dims = [2, 2];
        d.declaration = frame(
            b'm',
            &[
                field("dtype", frame(b's', dtype.as_bytes())),
                field("shape", wire_shape(&dims)),
            ]
            .concat(),
        );
        let p = Policy::new("wide", 1, vec![Output::Discrete(d)]).unwrap();
        let observation = |bytes: &[u8]| Observation {
            run: run(),
            output: "a".into(),
            data: Data::Document(wire_tensor(dtype, &dims, bytes)),
        };
        let reference = vec![0; 4 * width];
        for i in 0..4 {
            let mut candidate = reference.clone();
            candidate[(i + 1) * width - 1] = 1;
            let g = check(
                &[observation(&reference)],
                &[observation(&candidate)],
                &p,
                &work(),
                &ctx(),
            )
            .unwrap();
            assert_eq!(g[0].view().reason(), "exact");
            assert_position(g[0].view(), Some(i));
        }
    }
}

#[test]
fn topk_domain_precedes_other_defects_within_a_row() {
    for (row, index) in [
        ([3, 1, 5], 2),
        ([3, 3, 5], 2),
        ([3, 9, 5], 1),
        ([9, 3, 9], 0),
    ] {
        let g = ids_group(
            "topk",
            &[2, 3],
            &[0, 1, 2, 0, 1, 2],
            &[0, 1, 2, row[0], row[1], row[2]],
            vec![
                field("k", frame(b'i', &[3])),
                field(
                    "ref_logits",
                    wire_tensor("uint8", &[2, 5], &[9, 7, 5, 3, 1].repeat(2)),
                ),
                field("allow", frame(b'i', &[0])),
            ],
        );
        assert_eq!(g[0].view().reason(), "Structural(IndexDomain)");
        assert_position(g[0].view(), Some(3 + index));
    }
}

#[test]
fn invalid_discrete_layout_marks_the_whole_output() {
    let p = Policy::new(
        "tokens",
        1,
        vec![Output::Discrete(discrete("tokens", "exact"))],
    )
    .unwrap();
    for malformed in [
        vec![],
        vec![0xff],
        wire_tensor("uint8", &[1], &[1]),
        wire_tensor("int64", &[2], &[0; 16]),
    ] {
        let mut y = token(1);
        y.data = Data::Document(malformed);
        let g = check(&[token(1)], &[y], &p, &work(), &ctx()).unwrap();
        assert_eq!(g[0].view().reason(), "Structural(DTypeShapeMismatch)");
        assert_position(g[0].view(), None);
    }
}

fn topk_group(
    reference: &[u8],
    candidate: &[u8],
    k: u8,
    ordered: bool,
    logits: Vec<u8>,
    allow: Vec<u8>,
) -> Group {
    ids_group(
        "topk",
        &[(reference.len() / usize::from(k)) as u8, k],
        reference,
        candidate,
        vec![
            field("ref_logits", logits),
            field("allow", allow),
            field("allowance_source", frame(b's', b"certified")),
            field("ordered", frame(b'b', &[u8::from(ordered)])),
            field("k", frame(b'i', &[k])),
        ],
    )
}

#[test]
fn topk_skips_permitted_changes_inside_the_failing_row() {
    let reference = [0, 1].repeat(4);
    for ordered in [false, true] {
        for row in 0..4 {
            for (pair, expected) in [
                ([3, 1], None),
                ([0, 4], Some(1)),
                ([3, 4], Some(1)),
                ([4, 3], Some(0)),
            ] {
                let mut y = reference.clone();
                y[2 * row..2 * row + 2].copy_from_slice(&pair);
                let mut radii = [0; 20];
                radii[5 * row..5 * row + 5].copy_from_slice(&[3, 0, 0, 9, 0]);
                let g = topk_group(
                    &reference,
                    &y,
                    2,
                    ordered,
                    wire_tensor("uint8", &[4, 5], &[9, 7, 5, 3, 1].repeat(4)),
                    wire_tensor("uint8", &[4, 5], &radii),
                );
                let v = g[0].view();
                assert_eq!(v.scope(), "certified-uncertainty");
                if let Some(rank) = expected {
                    assert_eq!(v.status(), "Fail");
                    assert_position(v, Some(2 * row + rank));
                } else {
                    assert_eq!(v.status(), "Pass");
                    assert!(v.witness_record().is_none());
                }
            }
        }
    }
}

// Check all pairs on the required paths instead of propagating a floor.
// A single descending ID on a path forbids a tie between its endpoints.
fn first_infeasible(ids: &[u8], ordered: bool, scores: &[u8], radii: &[u8]) -> Option<usize> {
    let lower = |id: u8| i16::from(scores[id as usize]) - i16::from(radii[id as usize]);
    let mut failed = vec![false; ids.len()];
    for (rank, &id) in ids.iter().enumerate() {
        let upper = i16::from(scores[id as usize]) + i16::from(radii[id as usize]);
        let mut strict = false;
        let mut last = id;
        if ordered {
            for &next in &ids[rank + 1..] {
                strict |= last > next;
                if upper < lower(next) || (strict && upper == lower(next)) {
                    failed[rank] = true;
                    break;
                }
                last = next;
            }
        }
        for outside in 0..scores.len() as u8 {
            if !ids.contains(&outside)
                && (upper < lower(outside)
                    || (upper == lower(outside) && (strict || last > outside)))
            {
                failed[rank] = true;
                break;
            }
        }
    }
    if ordered {
        failed.iter().rposition(|&bad| bad)
    } else {
        failed.iter().position(|&bad| bad)
    }
}

#[test]
fn topk_witness_matches_pairwise_interval_constraints() {
    let scores = [6, 5, 4, 3];
    for radii in [
        [0, 0, 0, 0],
        [1, 1, 1, 1],
        [0, 3, 0, 4],
        [4, 0, 0, 0],
        [0, 0, 2, 1],
    ] {
        for ordered in [false, true] {
            for a in 0..4 {
                for b in 0..4 {
                    for c in 0..4 {
                        if a == b || a == c || b == c {
                            continue;
                        }
                        let ids = [a, b, c];
                        for n in [3, 4] {
                            if ids.contains(&3) && n == 3 {
                                continue;
                            }
                            let g = topk_group(
                                &[0, 1, 2],
                                &ids,
                                3,
                                ordered,
                                wire_tensor("uint8", &[1, n as u8], &scores[..n]),
                                wire_tensor("uint8", &[n as u8], &radii[..n]),
                            );
                            let r = g[0].view();
                            let expected =
                                first_infeasible(&ids, ordered, &scores[..n], &radii[..n]);
                            assert_eq!(
                                r.status(),
                                if expected.is_some() { "Fail" } else { "Pass" }
                            );
                            assert_eq!(
                                r.witness_record().map(|w| w.output_index),
                                expected.map(Some),
                                "{ids:?} {ordered} {radii:?} {n}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn topk_allowance_broadcasts_preserve_exact_endpoints() {
    let reference = [0, 1, 0, 1];
    let y = [0, 1, 2, 3];
    let scores = [10, 7, 5, 1, 9, 7, 6, 1];
    for allow in [
        frame(b'i', &[2]),
        frame(b'q', &[frame(b'i', &[7]), frame(b'i', &[4])].concat()),
        wire_tensor("float16", &[], &0x4000u16.to_le_bytes()),
        wire_tensor("int8", &[1], &[2]),
        wire_tensor("uint8", &[2, 1], &[0, 2]),
        wire_tensor("uint8", &[1, 4], &[2; 4]),
        wire_tensor("uint8", &[2, 4], &[0, 0, 0, 0, 2, 2, 2, 2]),
    ] {
        let g = topk_group(
            &reference,
            &y,
            2,
            false,
            wire_tensor("uint8", &[2, 4], &scores),
            allow,
        );
        assert_eq!(g[0].view().reason(), "Discrete");
        assert_position(g[0].view(), Some(3));
    }
}

#[test]
fn topk_witness_keeps_native_precision_and_signed_logits() {
    for (dtype, width) in [
        ("float16", 2),
        ("bfloat16", 2),
        ("float32", 4),
        ("float64", 8),
    ] {
        // Use subnormal units in the declared dtype.
        let mut scores = vec![0; 4 * width];
        for (i, x) in [9, 7, 6, 1].into_iter().enumerate() {
            scores[i * width] = x;
        }
        let mut allow = vec![0; width];
        allow[0] = 2;
        let g = topk_group(
            &[0, 1],
            &[2, 3],
            2,
            true,
            wire_tensor(dtype, &[1, 4], &scores),
            wire_tensor(dtype, &[], &allow),
        );
        assert_eq!(g[0].view().reason(), "Discrete");
        assert_position(g[0].view(), Some(1));
    }
    for (dtype, base) in [("int64", -5_i128), ("int64", 1 << 60), ("uint64", 1 << 63)] {
        let scores = [9, 7, 6, 1]
            .into_iter()
            .flat_map(|x| ((base + x) as u64).to_le_bytes())
            .collect::<Vec<_>>();
        let g = topk_group(
            &[0, 1],
            &[2, 3],
            2,
            false,
            wire_tensor(dtype, &[1, 4], &scores),
            frame(b'i', &[2]),
        );
        assert_eq!(g[0].view().reason(), "Discrete");
        assert_position(g[0].view(), Some(1));
    }
}

#[test]
fn topk_chain_stops_at_the_first_failed_constraint() {
    // Equal outsider floors retain the smallest ID. An open floor from
    // rank 2 must propagate through rank 1 when its upper end permits it.
    for (scores, radii, reference, ids, expected) in [
        ([0, 0, 0, 0, 0], [0; 5], [0, 1, 2], [0, 1, 3], 2),
        ([0, 0, 0, 0, 0], [0, 1, 0, 1, 0], [0, 1, 2], [0, 1, 3], 0),
        ([0, 0, 0, 1, 0], [0, 1, 0, 1, 0], [3, 0, 1], [0, 1, 3], 0),
        ([0, 0, 0, 0, 1], [0, 1, 1, 1, 0], [4, 0, 1], [0, 1, 2], 0),
    ] {
        let g = topk_group(
            &reference,
            &ids,
            3,
            true,
            wire_tensor("uint8", &[1, 5], &scores),
            wire_tensor("uint8", &[5], &radii),
        );
        assert_eq!(g[0].view().reason(), "Discrete");
        assert_position(g[0].view(), Some(expected));
    }
}

#[test]
fn topk_multiple_failures_follow_the_required_order() {
    // IDs 3 and 4 both lose to excluded ID 1 in the second row.
    // The unordered witness is the first losing ID in output order.
    // The ordered chain starts at the last rank and stops at its first failure.
    for (row, unordered_index, ordered_index) in [
        ([0, 3, 4], 4, 5),
        // Here the last rank clears the outsider before the chain fails.
        ([3, 4, 0], 3, 4),
    ] {
        for (ordered, index) in [(false, unordered_index), (true, ordered_index)] {
            let g = topk_group(
                &[0, 1, 2, 0, 1, 2],
                &[0, 1, 2, row[0], row[1], row[2]],
                3,
                ordered,
                wire_tensor("uint8", &[2, 5], &[9, 7, 5, 3, 1].repeat(2)),
                frame(b'i', &[0]),
            );
            assert_eq!(g[0].view().reason(), "Discrete");
            assert_position(g[0].view(), Some(index));
        }
    }
}

fn check_topk_native_endpoints(ordered: bool) {
    // The strongest excluded ID has lower endpoint base + 7. ID 2 can
    // reach base + 8, but ID 3 can only reach base + 3. Swapping the two
    // moves the witness while keeping the same infeasible selection.
    let (ids, expected) = if ordered { ([3, 2], 0) } else { ([2, 3], 1) };
    let check = |dtype: &str, width: usize, base: i128| {
        let mut scores = Vec::new();
        for offset in [9, 7, 6, 1] {
            scores.extend_from_slice(&(base + offset).to_le_bytes()[..width]);
        }
        let allow = if dtype.contains("float") {
            wire_tensor(dtype, &[], &2_u64.to_le_bytes()[..width])
        } else {
            frame(b'i', &[2])
        };
        let g = topk_group(
            &[0, 1],
            &ids,
            2,
            ordered,
            wire_tensor(dtype, &[1, 4], &scores),
            allow,
        );
        let view = g[0].view();
        assert_eq!(view.reason(), "Discrete", "{dtype} base {base}");
        assert_eq!(
            view.witness_record().unwrap().output_index,
            Some(expected),
            "{dtype} base {base}"
        );
    };
    // Small positive bit patterns count subnormal units in each format.
    for (dtype, width) in [
        ("float16", 2),
        ("bfloat16", 2),
        ("float32", 4),
        ("float64", 8),
    ] {
        check(dtype, width, 0);
    }

    // Put ID 2 on each representable sign or wrap boundary. A narrower
    // decode then reverses the ordering between IDs 2 and 3.
    for (dtype, width) in [
        ("int8", 1),
        ("uint8", 1),
        ("int16", 2),
        ("uint16", 2),
        ("int32", 4),
        ("uint32", 4),
        ("int64", 8),
        ("uint64", 8),
    ] {
        let signed = dtype.starts_with("int");
        let value_bits = width * 8 - usize::from(signed);
        if signed {
            check(dtype, width, -6); // Cross zero to detect unsigned decoding.
        }
        for bit in [7, 8, 15, 16, 31, 32, 63] {
            if bit < value_bits {
                let boundary = 1_i128 << bit;
                check(dtype, width, boundary - 6);
                if signed {
                    check(dtype, width, -boundary - 6);
                }
            }
        }
    }
}

#[test]
fn unordered_topk_preserves_native_interval_endpoints() {
    check_topk_native_endpoints(false);
}

#[test]
fn ordered_topk_preserves_native_interval_endpoints() {
    check_topk_native_endpoints(true);
}

#[test]
fn ordered_topk_tie_updates_the_floor_id() {
    // ID 0 wins a tie with excluded ID 2 and takes its place as the
    // lower bound. ID 1 would beat ID 2 on a tie, but loses to ID 0.
    for allow in [
        frame(b'i', &[0]),
        wire_tensor("uint8", &[5], &[1, 0, 0, 0, 0]),
    ] {
        let g = topk_group(
            &[0, 1],
            &[1, 0],
            2,
            true,
            wire_tensor("uint8", &[1, 5], &[0; 5]),
            allow,
        );
        assert_eq!(g[0].view().reason(), "Discrete");
        assert_position(g[0].view(), Some(0));
    }
}

#[test]
fn ordered_topk_floor_ownership_across_ties() {
    // The outsider sets the floor at 1. Vary the last selection's lower
    // endpoint below, at and above it. The next upper endpoint ties the
    // resulting floor. Permute all three IDs to test both tie directions.
    for [next, last, outside] in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        for lower in 0..=2 {
            for last_radius in [0, 1] {
                for next_radius in [0, 1] {
                    let mut scores = [0_u8; 4];
                    let mut radii = [0_u8; 4];
                    scores[outside] = 1;
                    scores[last] = lower + last_radius;
                    radii[last] = last_radius;
                    scores[next] = lower.max(1) - next_radius;
                    radii[next] = next_radius;
                    let mut reference = [0_u8, 1, 2, 3];
                    reference.sort_by_key(|&id| std::cmp::Reverse(scores[id as usize]));
                    // ID 3 loses to the outsider, so even a valid tied
                    // suffix produces a witness we can check.
                    let ids = [3, next as u8, last as u8];
                    let expected = first_infeasible(&ids, true, &scores, &radii).unwrap();
                    let g = topk_group(
                        &reference[..3],
                        &ids,
                        3,
                        true,
                        wire_tensor("uint8", &[1, 4], &scores),
                        wire_tensor("uint8", &[4], &radii),
                    );
                    let view = g[0].view();
                    assert_eq!(view.reason(), "Discrete");
                    assert_eq!(
                        view.witness_record().unwrap().output_index,
                        Some(expected),
                        "ids {ids:?}, scores {scores:?}, radii {radii:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn ordered_topk_raised_floor_closes_before_the_next_tie() {
    // Reading from the last rank, the larger ID must strictly beat the
    // outsider. Its interval reaches above that score, opening the floor.
    for [outside, last, smaller, larger] in [
        [2, 3, 0, 1],
        [1, 3, 0, 2],
        [0, 3, 1, 2],
        [1, 2, 0, 3],
        [0, 2, 1, 3],
        [0, 1, 2, 3],
    ] {
        // The owner's higher lower endpoint closes the floor. A smaller
        // ID can tie it, leaving ID 4 to fail at rank 0. A larger ID
        // loses that tie at rank 1.
        for (next, owner, expected) in [(smaller, larger, 0), (larger, smaller, 1)] {
            for [base, last_score, raised, owner_radius, next_radius] in [
                [0, 0, 1, 0, 0],
                [0, 1, 2, 1, 0],
                [1, 1, 3, 0, 1],
                [1, 2, 2, 1, 1],
            ] {
                let mut scores = [0_u8; 5];
                let mut radii = [0_u8; 5];
                scores[outside] = base;
                scores[last] = last_score;
                radii[last] = 1;
                scores[owner] = raised + owner_radius;
                radii[owner] = owner_radius;
                scores[next] = raised - next_radius;
                radii[next] = next_radius;

                let mut reference = [0_u8, 1, 2, 3, 4];
                reference.sort_by_key(|&id| std::cmp::Reverse(scores[id as usize]));
                let ids = [4, next as u8, owner as u8, last as u8];
                let g = topk_group(
                    &reference[..4],
                    &ids,
                    4,
                    true,
                    wire_tensor("uint8", &[1, 5], &scores),
                    wire_tensor("uint8", &[5], &radii),
                );
                let view = g[0].view();
                assert_eq!(view.reason(), "Discrete");
                assert_eq!(
                    view.witness_record().unwrap().output_index,
                    Some(expected),
                    "ids {ids:?}, scores {scores:?}, radii {radii:?}"
                );
            }
        }
    }
}
