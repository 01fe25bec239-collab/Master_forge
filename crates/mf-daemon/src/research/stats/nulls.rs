//! Eight independent boundary-null fixtures. Score every prefix, including
//! prefixes after a crossing. Replicate IDs are assigned before scheduling.
use super::{Block, Decision, Direction, Plan, Random, Sequential, Unit, Value};

fn uniform(random: &mut Random) -> f64 {
    // Midpoints keep log arguments inside (0,1).
    ((random.next() >> 12) as f64 + 0.5) / ((1u64 << 52) as f64)
}

fn gamma(random: &mut Random, shape: f64) -> f64 {
    if shape < 1. {
        return gamma(random, shape + 1.) * uniform(random).powf(1. / shape);
    }
    // Cubic rejection sampler for a unit-scale gamma variate.
    let d = shape - 1. / 3.;
    let c = (9. * d).sqrt().recip();
    loop {
        let normal =
            (-2. * uniform(random).ln()).sqrt() * (std::f64::consts::TAU * uniform(random)).cos();
        let v = 1. + c * normal;
        if v <= 0. {
            continue;
        }
        let cube = v * v * v;
        if uniform(random).ln() < 0.5 * normal * normal + d * (1. - cube + cube.ln()) {
            return d * cube;
        }
    }
}

fn stream(index: usize) -> (Option<usize>, u64) {
    let case = index / 1000;
    let mut random = Random(20261219 + index as u64);
    let d = if case.is_multiple_of(2) { -0.02 } else { 0.05 };
    let mean = (d + 1.) / 2.;
    let sd = if case < 2 { 0.1 } else { 0.6 };
    let concentration = 4. * mean * (1. - mean) / (sd * sd) - 1.;
    let plan = Plan {
        order: (1..=3000).collect(),
        unit: Unit::Other(0),
        lower: -1.,
        upper: 1.,
        margin: d,
        alpha: 0.05,
        direction: Direction::Gain,
    };
    let blocks: Vec<_> = plan
        .order
        .iter()
        .map(|&id| {
            let amount = match case / 2 {
                0 | 1 => {
                    let x = gamma(&mut random, mean * concentration);
                    let y = gamma(&mut random, (1. - mean) * concentration);
                    2. * (x / (x + y)) - 1.
                }
                2 => {
                    if uniform(&mut random) < mean {
                        1.
                    } else {
                        -1.
                    }
                }
                _ => {
                    if uniform(&mut random) < 0.02 {
                        -1.
                    } else {
                        (d + 0.02) / 0.98
                    }
                }
            };
            Block {
                id,
                value: Value {
                    amount,
                    unit: plan.unit,
                },
            }
        })
        .collect();
    let mut state = Sequential::new(&plan, &blocks).unwrap();
    let mut first = None;
    for (i, block) in blocks.iter().enumerate() {
        match state.advance(std::slice::from_ref(block)) {
            Decision::Pass => {
                first.get_or_insert(i + 1);
            }
            Decision::Continue => assert!(first.is_none() && i + 1 < blocks.len()),
            Decision::Fail => assert!(first.is_none() && i + 1 == blocks.len()),
            Decision::Stop(reason) => panic!("stream {index}, block {i}: {reason}"),
        }
    }
    (first, state.p_upper().to_bits())
}

#[test]
fn null_streams() {
    let serial: Vec<_> = (0..8000).map(stream).collect();
    let parallel: Vec<_> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|w| {
                scope.spawn(move || (2000 * w..2000 * (w + 1)).map(stream).collect::<Vec<_>>())
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect()
    });
    for (i, (a, b)) in serial.iter().zip(&parallel).enumerate() {
        assert_eq!(a, b, "stream {i}");
    }
    for (case, rows) in serial.chunks_exact(1000).enumerate() {
        let passes = rows.iter().filter(|r| r.0.is_some()).count();
        println!("case {case}: {passes}/1000 false passes");
        assert!(passes <= 50);
    }
}
