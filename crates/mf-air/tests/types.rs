use mf_air::*;
#[test]
fn positive_divisors_only() {
    for d in [0, -1, i64::MIN] {
        assert!(Dim::floor_div(Dim::Var("T".into()), d).is_err());
        assert!(Dim::modulo(Dim::Lit(3), d).is_err());
    }
    assert!(Dim::modulo(Dim::Lit(1), 1).is_ok());
}
#[test]
fn widths_floors_and_exact_attributes() {
    use DType::*;
    assert_eq!([U8, U16, U32, U64].map(DType::bits), [8, 16, 32, 64]);
    let formats = [F8E4M3, F8E5M2, F16, BF16, F32, F64];
    for (i, a) in formats.into_iter().enumerate() {
        for (j, b) in formats.into_iter().enumerate() {
            let expected = if i / 2 == j / 2 && i != j && i < 4 {
                F32
            } else {
                formats[i.max(j)]
            };
            assert_eq!(a.with_floor(b).unwrap(), expected);
        }
    }
    assert!(U64.with_floor(F32).is_err());
    for word in [0, 0x80000000, 0x7fc00001, 0xff800002] {
        assert_eq!(FloatBits::new(F32, word).unwrap().bits(), word);
    }
    assert!(FloatBits::new(F16, 65536).is_err());
    assert!(FloatBits::new(U16, 0).is_err());
}

#[test]
fn checked_extents_and_symbolic_ranges() {
    use std::collections::BTreeMap;
    let bindings = BTreeMap::from([("T".to_string(), 5u32)]);
    let d = Dim::Add(Box::new(Dim::Var("T".into())), Box::new(Dim::Lit(1)))
        .floor_div(2)
        .unwrap();
    assert_eq!(d.extent(&bindings), Ok(Some(3)));
    assert_eq!(d.extent(&BTreeMap::new()), Ok(None));
    let bad = Dim::Scale(-1, Box::new(Dim::Lit(3)));
    let mut b = AirBuilder::new();
    let x = b.op(Op::builtin("input", Type::f32([bad]), 0), &[]);
    assert!(b.validate(x).is_err());
    let factor = BoundedDim {
        name: "T".into(),
        min: 1,
        max: 4,
    };
    assert!(
        Dim::Product(factor.clone(), factor)
            .extent(&bindings)
            .is_err()
    );
}
