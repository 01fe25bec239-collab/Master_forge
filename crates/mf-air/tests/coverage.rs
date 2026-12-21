use mf_air::*;
#[test]
fn depth_is_independent_of_size() {
    let mut g = AirBuilder::new();
    let x = g.op(Op::builtin("const", Type::f32([]), 0), &[]);
    let root = g.region(&[], &[x]);
    let mut arena = Arena::default();
    let r = arena.intern(&g, root).unwrap();
    for size in [Size::Block, Size::Mechanism, Size::Region, Size::Operation] {
        for depth in [
            Coverage::Package {
                package: [1; 32],
                interface: [2; 32],
            },
            Coverage::Extracted { graph: [3; 32] },
        ] {
            assert_eq!(
                depth.replace(&mut arena, size, &[0], (&g, x)),
                Err(Error::Unsupported("validate the design before editing"))
            );
        }
    }
    let proof = Coverage::Property {
        root: r,
        name: "shape".into(),
        evidence: [4; 32],
    };
    assert!(proof.covers("shape"));
    assert!(!proof.covers("gradient"));
    let y = g.op(Op::builtin("const", Type::f32([]), 1), &[]);
    let edited = proof
        .replace(&mut arena, Size::Operation, &[0], (&g, y))
        .unwrap();
    assert!(!edited.covers("shape"));
    assert!(matches!(edited, Coverage::Checked(_)));
    assert!(
        proof
            .replace(&mut arena, Size::Block, &[0], (&g, y))
            .is_err()
    );
}
