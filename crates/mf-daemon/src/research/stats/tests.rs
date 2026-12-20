use super::*;

fn p(a: u64, b: u64) -> Probability {
    Probability::new(a, b).unwrap()
}

#[test]
fn exact_tails() {
    assert_eq!(binomial(6, 5, 1, 2, Tail::Upper).unwrap(), p(7, 64));
    assert_eq!(binomial(6, 1, 1, 2, Tail::Lower).unwrap(), p(7, 64));
    assert_eq!(binomial(2, 1, 1, 10, Tail::Lower).unwrap(), p(99, 100));
    assert_eq!(binomial(4, 0, 0, 1, Tail::Lower).unwrap(), p(1, 1));
    assert_eq!(binomial(4, 0, 1, 1, Tail::Lower).unwrap(), p(0, 1));
    assert_eq!(binomial(4, 4, 1, 1, Tail::Upper).unwrap(), p(1, 1));
    assert!(binomial(0, 0, 1, 2, Tail::Lower).is_err());
    assert!(binomial(2, 3, 1, 2, Tail::Lower).is_err());
    assert!(binomial(2, 1, 3, 2, Tail::Lower).is_err());
    assert!(binomial(2, 1, 1, 0, Tail::Upper).is_err());
    assert!(binomial(756, 0, 1, 100, Tail::Lower).unwrap() > p(1, 2000));
    assert!(binomial(757, 0, 1, 100, Tail::Lower).unwrap() < p(1, 2000));
    let q = binomial(128, 64, 1, 2, Tail::Lower).unwrap();
    assert_eq!(q, binomial(128, 64, 1, 2, Tail::Upper).unwrap());
    assert_eq!(
        q.fraction(),
        (
            "182116756481433273164755097604074381603".into(),
            "340282366920938463463374607431768211456".into()
        )
    );
}

#[test]
fn holm_keeps_missing_slots_and_exact_ties() {
    let result = holm(&[8, 9], &[(8, p(4, 100))], p(5, 100)).unwrap();
    assert!(result.iter().all(|r| !r.rejected));
    assert_eq!(result[0].adjusted, p(8, 100));
    assert_eq!(result[1].raw, None);
    let result = holm(&[9, 8], &[(9, p(1, 40)), (8, p(1, 40))], p(1, 20)).unwrap();
    assert_eq!(result[0].id, 8);
    assert!(result.iter().all(|r| r.rejected && r.adjusted == p(1, 20)));
    assert!(holm(&[9, 9], &[], p(1, 20)).is_err());
    assert!(holm(&[9], &[(9, p(1, 5)), (9, p(1, 5))], p(1, 20)).is_err());
    assert!(holm(&[9], &[(10, p(1, 5))], p(1, 20)).is_err());
}

fn val(x: f64) -> Value {
    Value {
        amount: x,
        unit: Unit::NatsPerToken,
    }
}

#[test]
fn counts_and_units() {
    let pooled = pooled_mean(&[(val(1.), 1), (val(2.), 9)]).unwrap();
    assert_eq!(pooled, (val(1.9), 10));
    assert_eq!(percentage(Some((1, 4))).unwrap(), 25.);
    assert!(percentage(Some((3, 2))).is_err());
    assert!(percentage(Some((0, 0))).is_err());
    assert_eq!(
        bits_per_byte(&[
            (
                Value {
                    unit: Unit::Bits,
                    amount: 5.
                },
                2
            ),
            (
                Value {
                    unit: Unit::Bits,
                    amount: 4.
                },
                1
            )
        ])
        .unwrap(),
        3.
    );
    assert_eq!(
        bits_per_byte(&[(
            Value {
                unit: Unit::Nats,
                amount: std::f64::consts::LN_2
            },
            1
        )])
        .unwrap(),
        1.
    );
    assert!(pooled_mean(&[(val(1.), u64::MAX), (val(2.), 1)]).is_err());
    assert!(pooled_mean(&[(val(f64::NAN), 1)]).is_err());
}

#[test]
fn mixed_units() {
    let bytes = Value {
        unit: Unit::BitsPerByte,
        amount: 1.,
    };
    assert!(pooled_mean(&[(val(1.), 2), (bytes, 3)]).is_err());
    assert!(bits_per_byte(&[(val(1.), 2)]).is_err());
    assert!(paired(&[(val(1.), bytes), (val(1.), val(0.))], plan()).is_err());
}

#[test]
fn percentage_needs_counts() {
    assert!(percentage(None).is_err());
}

fn plan() -> Resampling {
    Resampling {
        seed: 803,
        draws: 2000,
        confidence: 0.95,
    }
}
#[test]
fn single_run_interval() {
    assert!(paired(&[(val(1.), val(0.))], plan()).is_err());
    assert!(rank_intervals(&[(val(1.), val(0.))], plan()).is_err());
}

#[test]
fn paired_blocks_and_tied_ranks() {
    let rows = [
        (val(1.), val(0.)),
        (val(2.), val(1.)),
        (val(2.), val(1.)),
        (val(5.), val(4.)),
    ];
    let effect = paired(&rows, plan()).unwrap();
    assert_eq!(
        (effect.estimate, effect.low, effect.high, effect.valid),
        (1., 1., 1., 2000)
    );
    let (rho, tau) = rank_intervals(&rows, plan()).unwrap();
    assert_eq!((rho.estimate, tau.estimate), (1., 1.));
    assert!(rho.valid < 2000 && rho.valid > 0);
    assert!(rank_intervals(&[rows[0]; 3], plan()).is_err());
    let (rho, tau) = rank_intervals(
        &[
            (val(1.), val(1.)),
            (val(2.), val(1.)),
            (val(2.), val(2.)),
            (val(3.), val(3.)),
        ],
        plan(),
    )
    .unwrap();
    assert!((rho.estimate - 5. / 6.).abs() < 1e-14);
    assert!((tau.estimate - 0.8).abs() < 1e-14);
}

#[test]
fn holm_resolves_rational_neighbors_and_recomputes() {
    let level = p(1, 40);
    let rows = holm(
        &[1, 2],
        &[(1, p(10, 1000)), (2, p(20, 1000))],
        level.clone(),
    )
    .unwrap();
    assert!(rows.iter().all(|r| r.rejected));
    let invalidated = holm(&[1, 2], &[(2, p(20, 1000))], level.clone()).unwrap();
    assert!(invalidated.iter().all(|r| !r.rejected));
    for x in [12_499_999_999, 12_500_000_000, 12_500_000_001] {
        let result = holm(
            &[1, 2],
            &[(1, p(x, 1_000_000_000_000)), (2, p(1, 2))],
            level.clone(),
        )
        .unwrap();
        assert_eq!(result[0].rejected, x <= 12_500_000_000);
    }
    let a = binomial(64, 0, 10, 100, Tail::Lower).unwrap();
    let b = binomial(128, 0, 10, 100, Tail::Lower).unwrap();
    assert!(a > b && a > p(1, 920) && b < p(1, 1280));
}
