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
