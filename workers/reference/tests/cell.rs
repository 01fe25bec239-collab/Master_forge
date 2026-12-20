use mf_reference::two_tap;
use num_rational::BigRational;

#[test]
fn three_hand_fractions() {
    let mut lag = 0.;
    for (x, n, d) in [(0.5, 3, 8), (-0.25, -1, 16), (0.125, 1, 32)] {
        let y = two_tap([x], [lag]);
        assert_eq!(
            BigRational::from_float(y[0]).unwrap(),
            BigRational::new(n.into(), d.into())
        );
        lag = x;
    }
}

use mf_reference::{Carry, Readout, trace};
fn bits(frame: &mf_reference::Frame) -> Vec<u64> {
    frame
        .y
        .iter()
        .chain(&frame.state.lag)
        .chain(&frame.state.h)
        .map(|x| x.to_bits())
        .collect()
}

#[test]
fn carries_match_exact_cell_and_wiring() {
    let model = Readout::identity();
    let mut state = Carry::default();
    state.h[1] = 1.;
    let first = trace(&model, state, &[[1., 0., 0., 0.]]).unwrap();
    assert_eq!(first[0].y[0], 9. / 32.);
    assert_eq!(first[0].state.lag, [1., 0., 0., 0.]);
    let mut lag = [0i64; 4].map(|i| BigRational::from_integer(i.into()));
    let mut h = lag.clone();
    let inputs: Vec<_> = (0..16)
        .map(|t| std::array::from_fn(|i| ((t + 3 * i) % 7) as f64 / 4. - 0.75))
        .collect();
    let out = trace(&model, Carry::default(), &inputs).unwrap();
    let q = |n: i64| BigRational::from_integer(n.into());
    for (f, x) in out.iter().zip(inputs) {
        let old = h.clone();
        for j in 0..4 {
            let value = BigRational::from_float(x[j]).unwrap();
            let u = (&value * q(3) + &lag[j]) / q(4);
            lag[j] = value;
            h[j] = (&old[j] * q(4) + u * (q(2) + &old[(j + 1) % 4])) / q(8);
            let diff = BigRational::from_float(f.y[j]).unwrap() - &h[j];
            assert!(diff.clone() * diff <= q(1) / BigRational::from_integer((1i128 << 80).into()));
        }
    }
}
#[test]
fn split_resume_reset_interleaved() {
    let model = Readout::identity();
    let a: Vec<_> = (0..16).map(|j| [j as f64 / 16., -0.0, 1., -1.]).collect();
    let b: Vec<_> = a.iter().map(|x| x.map(|v| -v)).collect();
    let start = Carry::default();
    let full = trace(&model, start, &a).unwrap();
    let other = trace(&model, start, &b).unwrap();
    assert!(trace(&model, start, &[]).unwrap().is_empty());
    for cut in [1, 7, 8, 15] {
        let mut split = trace(&model, start, &a[..cut]).unwrap();
        let last = split.last().unwrap().state;
        split.extend(trace(&model, last, &a[cut..]).unwrap());
        assert!(full.iter().map(bits).eq(split.iter().map(bits)));
    }
    let mut states = [start; 2];
    for i in 0..16 {
        for (s, input, expected) in [(0, a[i], &full[i]), (1, b[i], &other[i])] {
            let frame = trace(&model, states[s], &[input]).unwrap()[0];
            assert_eq!(bits(&frame), bits(expected));
            states[s] = frame.state;
        }
    }
    states[0] = Carry::default();
    assert!(
        trace(&model, states[0], &a)
            .unwrap()
            .iter()
            .map(bits)
            .eq(full.iter().map(bits))
    );
}
