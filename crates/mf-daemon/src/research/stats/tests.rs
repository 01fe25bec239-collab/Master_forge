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

fn registration(n: usize) -> Plan {
    Plan {
        order: (0..n as u64).collect(),
        unit: Unit::NatsPerToken,
        lower: -1.,
        upper: 1.,
        margin: 0.,
        alpha: 0.05,
        direction: Direction::Gain,
    }
}
fn records(values: &[f64]) -> Vec<Block> {
    values
        .iter()
        .enumerate()
        .map(|(id, &x)| Block {
            id: id as u64,
            value: val(x),
        })
        .collect()
}

#[test]
fn changed_plan() {
    let mut plan = registration(2);
    let blocks = records(&[1., 1.]);
    let mut state = Sequential::new(&plan, &blocks).unwrap();
    assert_eq!(state.update(&blocks[..1], &plan), Decision::Continue);
    plan.alpha = 0.95;
    assert!(matches!(
        state.update(&blocks[1..], &plan),
        Decision::Stop(_)
    ));
}

#[test]
fn frozen_receipts() {
    let plan = registration(3);
    let blocks = records(&[1., -1., 1.]);
    let run = |sample: &[Block]| sequential_test(sample, &Sequential::new(&plan, &blocks).unwrap());
    assert_eq!(run(&blocks[..2]), Decision::Continue);
    assert_eq!(run(&blocks), Decision::Fail);
    assert!(matches!(run(&[blocks[0], blocks[2]]), Decision::Stop(_)));
    assert!(matches!(
        run(&[blocks[1], blocks[0], blocks[2]]),
        Decision::Stop(_)
    ));
    assert!(matches!(run(&[blocks[0], blocks[0]]), Decision::Stop(_)));
    assert!(matches!(run(&records(&[1., 0., 1.])), Decision::Stop(_)));
    assert!(Sequential::new(&plan, &blocks[..2]).is_err());
    let invalid = records(&[1., -1., 1.1]);
    assert!(matches!(
        sequential_test(&invalid, &Sequential::new(&plan, &invalid).unwrap()),
        Decision::Stop(_)
    ));
}

#[test]
fn sequential_peak_and_boundaries() {
    let mut plan = registration(40);
    let mut data = [-1.; 40];
    data[..12].fill(1.);
    let blocks = records(&data);
    let mut seq = Sequential::new(&plan, &blocks).unwrap();
    assert_eq!(seq.update(&blocks[..12], &plan), Decision::Pass);
    let p = seq.p_upper();
    assert!(p < 0.05);
    assert_eq!(seq.update(&blocks[12..], &plan), Decision::Pass);
    assert_eq!(seq.p_upper(), p);
    let run = |plan: &Plan| sequential_test(&blocks, &Sequential::new(plan, &blocks).unwrap());
    plan.margin = -1.;
    assert_eq!(run(&plan), Decision::Pass);
    plan.margin = 1.;
    assert_eq!(run(&plan), Decision::Fail);
    plan.direction = Direction::Harm;
    assert_eq!(run(&plan), Decision::Pass);
    plan.lower = plan.upper;
    assert!(Sequential::new(&plan, &blocks).is_err());
}

#[test]
fn sequential_known_values_and_holm() {
    let blocks = records(&[1., 1., 0., -1., 1., 1., 1., 1., 1., 1., 1., 1.]);
    let plan = registration(blocks.len());
    let mut state = Sequential::new(&plan, &blocks).unwrap();
    assert!(state.evidence().is_none());
    // Rounded independently from the 24 products at 80 decimal digits.
    for (i, expected) in [
        0.8638026100347703,
        0.7121733957881153,
        0.7121733957881153,
        0.7121733957881153,
        0.7121733957881153,
        0.7121733957881153,
        0.6405462730931514,
        0.5143937732611671,
        0.3951979782470551,
        0.2898832192089372,
        0.2031750148708338,
        0.1365211637906017,
    ]
    .iter()
    .enumerate()
    {
        state.advance(&blocks[i..=i]);
        assert!(state.p_upper() >= *expected && state.p_upper() - expected < 1e-12);
    }
    let rows = holm(&[0], &[(0, state.evidence().unwrap())], p(1, 5)).unwrap();
    assert!(rows[0].rejected);
    assert!(matches!(state.advance(&blocks), Decision::Stop(_)));
    assert_eq!(state.evidence(), None);
    assert_eq!(state.p_upper(), 1.);
}

#[test]
fn refused_sequence_stays_stopped() {
    let mut blocks = records(&[1., 1.]);
    blocks[0].value.unit = Unit::Seconds;
    let plan = registration(2);
    let mut state = Sequential::new(&plan, &blocks).unwrap();
    assert!(matches!(state.update(&blocks, &plan), Decision::Stop(_)));
    assert!(matches!(
        state.update(&blocks[1..], &plan),
        Decision::Stop(_)
    ));
    let mut invalid = plan.clone();
    invalid.order[1] = 0;
    assert!(Sequential::new(&invalid, &blocks).is_err());
    let valid = records(&[1., 1.]);
    let mut ambiguous = plan;
    ambiguous.alpha = 0.8638026100347703;
    let mut state = Sequential::new(&ambiguous, &valid).unwrap();
    assert!(matches!(
        state.update(&valid[..1], &ambiguous),
        Decision::Stop(_)
    ));
}

#[test]
fn fixed_draw_order() {
    let pairs = [-1., 2., 3., 8.].map(|v| (val(v), val(0.)));
    let bounds = paired(
        &pairs,
        Resampling {
            seed: 803,
            draws: 21,
            confidence: 0.95,
        },
    )
    .unwrap();
    assert_eq!(bounds.estimate, 3.);
    assert!((bounds.low - 0.75).abs() < 1e-14);
    assert!((bounds.high - 5.25).abs() < 1e-14);
}

#[test]
fn cancellation_in_pooled_means() {
    let xs = [1e16, 1., -1e16].map(|v| (val(v), 1));
    assert_eq!(pooled_mean(&xs).unwrap().0.amount, 1. / 3.);
    assert_eq!(
        pooled_mean(&[(val(1.), (1 << 53) + 1), (val(-1.), 1 << 53)])
            .unwrap()
            .0
            .amount,
        2f64.powi(-54)
    );
    assert_eq!(
        pooled_mean(&[(val(f64::MAX), 3)]).unwrap().0.amount,
        f64::MAX
    );
    let tiny = f64::from_bits(1);
    for (units, rounded) in [(1, 0), (3, 2), (5, 2)] {
        assert_eq!(
            pooled_mean(&[(val(f64::from_bits(units)), 1), (val(0.), 1)])
                .unwrap()
                .0
                .amount,
            rounded as f64 * tiny
        );
    }
}

#[test]
fn cancellation_in_resampled_pairs() {
    // Seed 17 draws indices [0,1,2] in the first replicate.
    let rows = [1e16, 1., -1e16].map(|v| (val(v), val(0.)));
    let result = paired(
        &rows,
        Resampling {
            seed: 17,
            draws: 1,
            confidence: 0.95,
        },
    )
    .unwrap();
    assert_eq!(
        (result.low, result.high, result.estimate),
        (1. / 3., 1. / 3., 1. / 3.)
    );
    let rows = [(val(1e16), val(-1.)), (val(0.), val(1e16))];
    assert_eq!(paired(&rows, plan()).unwrap().estimate, 0.5);
}

#[test]
fn zero_row_count() {
    assert!(pooled_mean(&[(val(3.), 1), (val(1.), 0)]).is_err());
    let bits = Value {
        amount: 1.,
        unit: Unit::Bits,
    };
    assert!(bits_per_byte(&[(bits, 1), (bits, 0)]).is_err());
}

#[test]
fn negative_information() {
    for unit in [Unit::Bits, Unit::Nats] {
        assert!(bits_per_byte(&[(Value { amount: -1., unit }, 4)]).is_err());
    }
}

#[test]
fn invalid_resampling() {
    let pairs = [(val(1.), val(2.)), (val(3.), val(4.))];
    for confidence in [0., 1., f64::NAN] {
        let config = Resampling {
            confidence,
            draws: 2,
            ..plan()
        };
        assert!(paired(&pairs, config).is_err());
        assert!(rank_intervals(&pairs, config).is_err());
    }
    let config = Resampling { draws: 0, ..plan() };
    assert!(paired(&pairs, config).is_err());
}

#[test]
fn invalid_probability() {
    assert!(Probability::new(0, 0).is_err());
    assert!(Probability::new(3, 2).is_err());
}

#[test]
fn invalid_holm_family_or_level() {
    assert!(holm(&[], &[], p(1, 20)).is_err());
    for level in [p(0, 1), p(1, 1)] {
        assert!(holm(&[1], &[], level).is_err());
    }
}

#[test]
fn invalid_sequential_level() {
    let blocks = records(&[1., 1.]);
    for alpha in [0., 1., f64::NAN] {
        let plan = Plan {
            alpha,
            ..registration(2)
        };
        assert!(Sequential::new(&plan, &blocks).is_err());
    }
}

#[test]
fn empty_sequential_chunk() {
    let plan = registration(2);
    let blocks = records(&[1., 1.]);
    let mut state = Sequential::new(&plan, &blocks).unwrap();
    assert_eq!(state.advance(&blocks[..1]), Decision::Continue);
    assert!(matches!(state.advance(&[]), Decision::Stop(_)));
    assert!(state.evidence().is_none());
}

#[test]
fn impossible_superiority_fails_without_rounding() {
    let blocks = records(&[-1., 0.]);
    let mut plan = registration(2);
    plan.alpha = 1f64.next_down();
    for direction in [Direction::Gain, Direction::Harm] {
        plan.direction = direction;
        for d in [1., 2.] {
            plan.margin = if direction == Direction::Gain { d } else { -d };
            let mut state = Sequential::new(&plan, &blocks).unwrap();
            assert_eq!(state.advance(&blocks), Decision::Fail);
            assert_eq!(state.evidence(), Some(p(1, 1)));
            let mut prefix = Sequential::new(&plan, &blocks).unwrap();
            assert_eq!(prefix.advance(&blocks[..1]), Decision::Fail);
        }
    }
    plan.direction = Direction::Gain;
    plan.margin = -1.;
    let mut state = Sequential::new(&plan, &blocks).unwrap();
    assert_eq!(state.advance(&blocks[..1]), Decision::Continue);
    assert_eq!(state.advance(&blocks[1..]), Decision::Pass);
    let flat = records(&[-1., -1.]);
    assert_eq!(
        sequential_test(&flat, &Sequential::new(&plan, &flat).unwrap()),
        Decision::Fail
    );
}

#[test]
fn mean_rounds_up_for_division_remainder() {
    let upper = 0x0020_0000_0000_0001;
    let rows = [
        (val(f64::from_bits(upper)), 2),
        (val(f64::from_bits(upper - 1)), 1),
    ];
    assert_eq!(pooled_mean(&rows).unwrap().0.amount.to_bits(), upper);
}

#[test]
fn mean_rounds_up_for_discarded_bits() {
    let rows = [1., 1. + 2f64.powi(-51), f64::from_bits(4), 2.].map(|x| (val(x), 1));
    assert_eq!(
        pooled_mean(&rows).unwrap().0.amount.to_bits(),
        0x3ff0_0000_0000_0001
    );
}
