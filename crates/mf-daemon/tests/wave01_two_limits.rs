#![forbid(unsafe_code)]

use mf_check::{Oracle, Population, Regime, Workload, scope_check};

fn scan(decay: [f64; 2]) -> Workload {
    Workload {
        id: "probe".into(),
        op: "chunked_scan".into(),
        implementation: "impls.scan_chunked".into(),
        t: 2,
        d: 1,
        c: 2,
        dtype: "float32".into(),
        device: "cpu".into(),
        population: [
            ("decay".into(), Population::Bounds(decay.into())),
            ("b_scale".into(), Population::Number(1.)),
        ]
        .into(),
    }
}

#[test]
fn equal_decay_endpoints_are_in_random_scope() {
    assert_eq!(
        scope_check(&scan([0.7, 0.7]), Oracle::Magnitude),
        Ok(Regime::ScanRandom)
    );
}

#[test]
fn narrow_decay_interval_is_in_band_scope() {
    assert_eq!(
        scope_check(&scan([0.18, 0.19]), Oracle::Magnitude),
        Ok(Regime::ScanBand)
    );
}

fn assert_refused(bounds: [f64; 2]) {
    // Scan regime selection uses decay and b_scale. Even unused fields like
    // dist must pass the population check before a regime can be returned.
    for field in ["dist", "decay", "b_scale"] {
        let mut work = scan([0.68, 0.70]);
        work.population
            .insert(field.into(), Population::Bounds(bounds.into()));
        let outcome = scope_check(&work, Oracle::Magnitude);
        assert!(outcome.is_err(), "{field}={bounds:?} returned {outcome:?}");
    }
}

#[test]
fn scan_refuses_nonfinite_endpoints_in_either_position() {
    let mut work = scan([0.68, 0.70]);
    assert_eq!(
        scope_check(&work, Oracle::Magnitude),
        Ok(Regime::ScanRandom)
    );
    work.population
        .insert("dist".into(), Population::Bounds(vec![0.8, 0.9]));
    assert_eq!(
        scope_check(&work, Oracle::Magnitude),
        Ok(Regime::ScanRandom)
    );

    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_refused([0.8, invalid]);
        assert_refused([invalid, 0.8]);
    }
}

#[test]
fn scan_refuses_reversed_intervals() {
    assert_refused([0.70, 0.68]);
    assert_refused([0.19, 0.18]);
}
