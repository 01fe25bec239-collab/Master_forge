use mf_eve::{GradientError::*, Metadata, gradient, readout_gradient};
use mf_reference::{Carry, Readout, trace};

fn meta() -> Metadata {
    Metadata {
        version: Some(1),
        seed: Some(0),
        cases: Some(1),
        step: Some(1. / 4096.),
    }
}
#[test]
fn reject_incomplete_gradient() {
    for m in [
        Metadata {
            step: None,
            ..meta()
        },
        Metadata {
            seed: None,
            ..meta()
        },
        Metadata {
            version: None,
            ..meta()
        },
        Metadata {
            cases: None,
            ..meta()
        },
    ] {
        assert_eq!(
            gradient(m, &[&vec![1.]], &[2.], |x| x[0] * x[0]).unwrap_err(),
            MissingMetadata
        )
    }
}
#[test]
fn reject_overlap() {
    let x = vec![1., 2., 3.];
    assert_eq!(
        gradient(meta(), &[&x, &x], &[0.; 6], |_| 0.).unwrap_err(),
        SharedStorage
    );
    assert!(gradient(meta(), &[&x, &x.clone()], &[0.; 6], |_| 0.).is_ok());
}
#[test]
fn all_twenty_derivatives() {
    let x = vec![[0.5, -0.25, 0.75, 0.125]; 16];
    let frames = trace(&Readout::identity(), Carry::default(), &x).unwrap();
    let features = frames.iter().map(|f| f.state.h).collect::<Vec<_>>();
    let y = frames.iter().map(|f| f.y).collect::<Vec<_>>();
    let targets = vec![[0.125; 4]; 16];
    let analytic = readout_gradient(&features, &y, &targets).unwrap();
    let mut start = vec![0.; 20];
    for i in 0..4 {
        start[i * 5] = 1.
    }
    let loss = |p: &[f64]| {
        let model = Readout {
            weights: std::array::from_fn(|i| std::array::from_fn(|j| p[4 * i + j])),
            bias: p[16..].try_into().unwrap(),
        };
        let mut sum = 0.;
        for frame in trace(&model, Carry::default(), &x).unwrap() {
            for v in frame.y {
                sum += (v - 0.125) * (v - 0.125)
            }
        }
        sum / 64.
    };
    let report = gradient(meta(), &[&start], &analytic, loss).unwrap();
    assert_eq!(report.step, 1. / 4096.);
    assert!(report.first_difference(1. / 1073741824.).unwrap().is_none());
    let bad = gradient(meta(), &[&start], &analytic.map(|x| -x), loss).unwrap();
    assert!(bad.first_difference(1. / 1073741824.).unwrap().is_some());
}

#[test]
fn comparison_rejects_invalid_results() {
    let probe = || gradient(meta(), &[&vec![1.]], &[2.], |x| x[0] * x[0]).unwrap();
    let mut g = probe();
    g.step = 0.;
    assert_eq!(g.first_difference(0.), Err(MissingMetadata));
    let mut g = probe();
    g.version = 0;
    assert_eq!(g.first_difference(0.), Err(MissingMetadata));
    let mut g = probe();
    g.cases = 0;
    assert_eq!(g.first_difference(0.), Err(MissingMetadata));
    let mut g = probe();
    g.inputs.clear();
    assert_eq!(g.first_difference(0.), Err(Shape));
    let mut g = probe();
    g.central.clear();
    assert_eq!(g.first_difference(0.), Err(Shape));
    let mut g = probe();
    g.analytic.push(2.);
    assert_eq!(g.first_difference(0.), Err(Shape));
    let mut g = probe();
    g.central[0] = f64::NAN;
    assert_eq!(g.first_difference(0.), Err(InvalidNumber));
    let mut g = probe();
    g.analytic[0] = f64::INFINITY;
    assert_eq!(g.first_difference(0.), Err(InvalidNumber));
    let mut g = probe();
    g.inputs[0][0] = f64::MAX;
    assert_eq!(g.first_difference(0.), Err(InvalidNumber));
}

#[test]
fn empty_vectors_do_not_share_storage() {
    let a = vec![];
    let b = vec![];
    assert_eq!(gradient(meta(), &[&a, &b], &[], |_| 0.).unwrap_err(), Shape);
    let g = gradient(meta(), &[&a, &b, &vec![1.]], &[1.], |x| x[0]).unwrap();
    assert_eq!(g.first_difference(0.), Ok(None));
}
