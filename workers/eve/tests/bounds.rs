use mf_eve::{Precision::*, bounds::*, screen::*};
fn profile() -> Scope<'static> {
    Scope {
        op: "linrec",
        implementation: "seq",
        device: "cpu",
        torch_version: "2.15.0",
        t: 1024,
        d: 256,
        chunk: 1,
        precision: F32,
        lambda: 1.,
        iid_normal_f32: true,
        attested: true,
    }
}
#[test]
fn only_calibrated_recurrences() {
    for (precision, lambda, c, u) in [
        (F32, 1., 0.258, 16777216.),
        (Bf16, 1., 0.273, 256.),
        (F16, 1., 0.261, 2048.),
        (F32, 0.9, 0.310, 16777216.),
        (F32, 0.99, 0.122, 16777216.),
        (F32, 0.999, 0.153, 16777216.),
        (F16, 0.9, 0.208, 2048.),
    ] {
        let s = Scope {
            precision,
            lambda,
            ..profile()
        };
        let expected = 4. * c / u
            * if lambda == 1. {
                32.
            } else {
                1. / (1. - lambda)
            };
        assert_eq!(tier_p_threshold(&s).unwrap(), expected);
    }
    for scope in [
        Scope {
            op: "attention",
            ..profile()
        },
        Scope {
            t: 65537,
            ..profile()
        },
        Scope {
            t: 1023,
            ..profile()
        },
        Scope {
            lambda: f64::NAN,
            ..profile()
        },
        Scope {
            lambda: 0.99,
            precision: F16,
            ..profile()
        },
        Scope {
            implementation: "par",
            ..profile()
        },
        Scope {
            attested: false,
            ..profile()
        },
        Scope {
            iid_normal_f32: false,
            ..profile()
        },
        Scope {
            device: "unknown",
            ..profile()
        },
    ] {
        assert_eq!(tier_p_threshold(&scope), Err(NoCalibratedPolicyForScope));
    }
}
fn evidence() -> Evidence {
    Evidence {
        rne: true,
        gradual: true,
        covered: true,
        separate: true,
        independent: true,
        zero_sign_observable: false,
        work: 1000,
        cells: 1000,
    }
}
#[test]
fn signed_affine_hull() {
    let a = 1. + f32::EPSILON;
    let b = 1. - f32::EPSILON;
    let delta = 1. / (1u64 << 46) as f64;
    let step = AffineStep {
        stored: a,
        declared: a as f64,
        input: -1.,
        modes: Modes::Both,
        valid: true,
        reference: -delta,
    };
    let flip = AffineStep {
        stored: -1.,
        declared: -1.,
        input: 0.,
        reference: delta,
        ..step
    };
    let hull = affine_hull(b, &[step, flip], &evidence()).unwrap();
    assert_eq!(hull[0].lo as f64, -delta);
    assert_eq!(hull[0].hi, 0.);
    assert_eq!(hull[1].lo, 0.);
    assert_eq!(hull[1].hi as f64, delta);
    assert_eq!(hull[1].radius, delta);
    let overflow = AffineStep {
        stored: 2.,
        declared: 2.,
        input: -f32::MAX,
        reference: f32::MAX as f64,
        ..step
    };
    assert!(affine_hull(f32::MAX, &[overflow], &evidence()).is_err());
    assert!(
        affine_hull(
            f32::MAX,
            &[AffineStep {
                modes: Modes::Fused,
                ..overflow
            }],
            &evidence()
        )
        .is_ok()
    );
    for e in [
        Evidence {
            zero_sign_observable: true,
            ..evidence()
        },
        Evidence {
            gradual: false,
            ..evidence()
        },
        Evidence {
            independent: false,
            ..evidence()
        },
        Evidence {
            work: 0,
            ..evidence()
        },
    ] {
        assert!(affine_hull(1., &[step], &e).is_err())
    }
}
#[test]
fn every_ordered_split() {
    let leaf = |x| Leaf {
        lo: x,
        hi: x,
        weight: 1.,
    };
    let terms = [leaf(16777216.), leaf(1.), leaf(1.)];
    let h = ordered_tree(&terms, 16777218., &evidence()).unwrap();
    assert_eq!((h.lo, h.hi, h.radius), (16777216., 16777218., 2.));
    assert!(ordered_tree(&[leaf(1.); 65], 1., &evidence()).is_err());
    assert!(
        ordered_tree(
            &terms,
            1.,
            &Evidence {
                separate: false,
                ..evidence()
            }
        )
        .is_err()
    );
    assert!(
        ordered_tree(
            &terms,
            1.,
            &Evidence {
                cells: 1,
                ..evidence()
            }
        )
        .is_err()
    );
    assert!(
        ordered_tree(
            &terms,
            1.,
            &Evidence {
                covered: false,
                ..evidence()
            }
        )
        .is_err()
    );
}
#[test]
fn sequential_shadow() {
    let model = Linear {
        lambda: 1.,
        input: F32,
        state: F32,
    };
    let bound = linear_bound(
        model,
        &[16777216., 1., 1.],
        &[16777216., 16777217., 16777218.],
        &evidence(),
    )
    .unwrap();
    assert!(bound[1] >= 1. && bound[2] >= 2.);
    assert!(linear_bound(model, &[1. + f64::EPSILON], &[1.], &evidence()).is_err());
    assert!(
        linear_bound(
            Linear {
                lambda: 2f64.powi(-150),
                ..model
            },
            &[1.],
            &[1.],
            &evidence()
        )
        .is_err()
    );
    assert!(
        linear_bound(
            Linear {
                input: F16,
                state: Bf16,
                ..model
            },
            &[1.],
            &[1.],
            &evidence()
        )
        .is_err()
    );
    assert_eq!(
        linear_bound(
            Linear {
                input: Bf16,
                state: Bf16,
                ..model
            },
            &[1.; 257],
            &[1.; 257],
            &evidence()
        ),
        Err(BoundError::Vacuous)
    );
}

#[test]
fn affine_requires_evidence_for_each_separate_step() {
    let e = Evidence {
        separate: false,
        ..evidence()
    };
    let fused = AffineStep {
        stored: 1.,
        declared: 1.,
        input: 0.,
        reference: 1.,
        valid: true,
        modes: Modes::Fused,
    };
    assert!(affine_hull(1., &[fused], &e).is_ok());
    for modes in [Modes::Separate, Modes::Both] {
        let steps = [fused, AffineStep { modes, ..fused }];
        assert_eq!(
            affine_hull(1., &steps, &e).unwrap_err(),
            BoundError::Inapplicable
        );
    }
}
