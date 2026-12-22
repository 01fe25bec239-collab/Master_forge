use mf_air::*;
fn t() -> Type {
    Type::f32([Dim::Lit(1)])
}
#[test]
fn forged_builtin() {
    let mut b = AirBuilder::new();
    let v = b.op(Op::builtin("input", Type::f32([Dim::Lit(7)]), 0), &[]);
    let mut op = Op::builtin("add", t(), 0);
    op.external = true;
    op.words = [0, 42];
    let n = b.op(op, &[v]);
    assert!(b.validate(n).is_err());
    assert!(b.encode(n).is_err());
}
#[test]
fn custom_and_unknown_are_not_builtins() {
    for name in ["custom", "made_up"] {
        let mut b = AirBuilder::new();
        let n = b.op(Op::builtin(name, t(), 17), &[]);
        assert!(b.encode(n).is_err());
    }
}
#[test]
fn opaque_signature_binds_inputs_and_result() {
    let m = |a, b| {
        Op::opaque("leaf", 1, [1; 32], [2; 32], vec![a], b)
            .def
            .meaning()
    };
    assert_ne!(m(t(), t()), m(Type::boolean(), t()));
    assert_ne!(m(t(), t()), m(t(), Type::boolean()));
}
#[test]
fn check_commutation_ports() {
    let mut b = AirBuilder::new();
    let n = b.op(Op::builtin("input", t(), 0), &[]);
    let mut a = Op::builtin("add", t(), 0);
    a.def.commutative_operands = vec![(9, 9)];
    let x = b.op(a, &[n, n]);
    assert!(b.validate(x).is_err());
}
#[test]
fn repeated_pure_projection() {
    let mut b = AirBuilder::new();
    let x = b.op(Op::builtin("input", t(), 0), &[]);
    let k = Type::Key("rbg".into(), 1);
    let y = b.op(Op::builtin("input", k.clone(), 1), &[]);
    let pair = b.op(Op::builtin("tuple", Type::Tuple(vec![t(), k]), 0), &[x, y]);
    let args = [0, 0].map(|i| b.op(Op::builtin("proj", t(), i), &[pair]));
    let r = b.region(&[], &args);
    b.validate(r).unwrap()
}
#[test]
fn joint_domain() {
    let f = |min, max| BoundedDim {
        name: "N".into(),
        min,
        max,
    };
    let mut b = AirBuilder::new();
    let r = b.op(
        Op::builtin("input", Type::f32([Dim::Product(f(1, 3), f(4, 5))]), 0),
        &[],
    );
    assert!(b.validate(r).is_err());
}
#[test]
fn equivalent_extents() {
    let mut b = AirBuilder::new();
    let a = b.op(
        Op::builtin("input", Type::f32([Dim::Lit(3).floor_div(2).unwrap()]), 0),
        &[],
    );
    let n = b.op(Op::builtin("neg", t(), 0), &[a]);
    b.validate(n).unwrap()
}
#[test]
fn reject_deep_types_before_clone() {
    let mut ty = t();
    let mut dim = Dim::Lit(0);
    for _ in 0..128 {
        ty = Type::Set(Box::new(ty));
        dim = Dim::Scale(2, Box::new(dim))
    }
    for ty in [ty, Type::f32([dim])] {
        let mut b = AirBuilder::new();
        let r = b.op(Op::builtin("input", ty, 0), &[]);
        assert_eq!(b.validate(r), Err(Error::Limit));
        assert_eq!(Arena::default().intern(&b, r), Err(Error::Limit));
    }
}
#[test]
fn state_floor_changes_boundary() {
    let spec = |floor| {
        Type::State(Box::new(Type::Scalar(Precision {
            requested: DType::F32,
            floor,
            unit: None,
        })))
    };
    let m = |ty| {
        Op::opaque("state", 1, [0; 32], [1; 32], vec![ty], t())
            .def
            .meaning()
    };
    assert_ne!(m(spec(None)), m(spec(Some(DType::BF16))));
}
#[test]
fn subject_zero_order() {
    let mut b = AirBuilder::new();
    let k = 2060000u32;
    let mut n = b.op(Op::builtin("input", t(), k), &[]);
    for j in 0..=k % 7 {
        let z = k
            .wrapping_mul(2654435761)
            .wrapping_add(j.wrapping_mul(2246822519));
        let c = b.op(Op::builtin("const", t(), z), &[]);
        n = b.op(
            Op::builtin(["add", "mul", "sub"][(z % 3) as usize], t(), 0),
            &if z % 2 == 0 { [n, c] } else { [c, n] },
        );
    }
    let vals: Vec<_> = b
        .encode(n)
        .unwrap()
        .iter()
        .map(|r| u32::from_le_bytes(r.bytes[54..58].try_into().unwrap()))
        .collect();
    assert_eq!(
        vals,
        [
            2698935603, 2500257861, 2301580119, 2060000, 54757600, 0, 0, 253435342, 0, 0,
            452113084, 0, 0
        ]
    );
    assert!(include_str!("data/bank-v1.txt").contains("2060000"));
}
#[test]
fn segment_tag_matches_definition() {
    for external in [false, true] {
        let mut op = Op::builtin("const", t(), 0);
        if external {
            op.def.name = "leaf".into();
            op.def.rule = "()->(f32) elementwise".into();
            op.def.external_outputs = Some(1);
            op.external = true
        }
        let mut b = AirBuilder::new();
        let n = b.op(op.clone(), &[]);
        let mut bytes = b.encode_segment(n).unwrap();
        bytes[43] = if external { 1 } else { 2 };
        let id = mf_types::ObjectType::AIR_SEGMENT.id_of(&bytes);
        assert_eq!(
            decode(
                &bytes,
                id,
                &[registry::Entry::record(op.def.clone()).unwrap()],
                Limits {
                    bytes: bytes.len(),
                    nodes: 1,
                    items: 16,
                    depth: 1
                }
            ),
            Err(Error::Binding)
        );
        op.external = !external;
        let x = b.op(op, &[]);
        assert_eq!(b.encode(x), Err(Error::Binding));
    }
}
#[test]
fn state_schema_floor() {
    let spec = |floor| {
        Type::State(Box::new(Type::Scalar(Precision {
            requested: DType::F32,
            floor,
            unit: None,
        })))
    };
    assert_ne!(
        spec(None).state_spec_digest().unwrap(),
        spec(Some(DType::BF16)).state_spec_digest().unwrap()
    );
}
#[test]
fn compare_equivalent_extents() {
    let mut b = AirBuilder::new();
    let left = b.op(
        Op::builtin("input", Type::f32([Dim::Lit(3).floor_div(2).unwrap()]), 0),
        &[],
    );
    let right = b.op(Op::builtin("input", t(), 1), &[]);
    let Type::Scalar(boolean) = Type::boolean() else {
        panic!()
    };
    let answer = Type::Tensor(boolean, vec![Dim::Lit(1)]);
    let n = b.op(Op::builtin("lt", answer, 0), &[left, right]);
    b.validate(n).unwrap();
    // One answer cannot stand for an array, whatever its length.
    let n = b.op(Op::builtin("lt", Type::boolean(), 0), &[left, right]);
    assert_eq!(b.validate(n), Err(Error::Invalid("ShapeMismatch")));
}

#[test]
fn raw_rows_reject_depth_before_ownership_transfer() {
    let mut ty = t();
    for _ in 0..128 {
        ty = Type::Set(Box::new(ty));
    }
    let mut b = AirBuilder::new();
    let r = b.push(Row {
        kind: Kind::Region(vec![ty]),
        regions: 0,
        links: vec![],
        derivative: None,
    });
    assert_eq!(b.validate(r), Err(Error::Limit));
    assert!(b.rows().is_empty());
}
