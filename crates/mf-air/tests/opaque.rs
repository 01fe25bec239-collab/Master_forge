use mf_air::*;
#[test]
fn opaque_leaves_observe_and_grant_nothing() {
    let mut b = AirBuilder::new();
    let token = Type::Token("foreign".into());
    let op = Op::opaque(
        "unreadable",
        1,
        [5; 32],
        [6; 32],
        vec![token.clone()],
        token.clone(),
    );
    assert!(!op.def.respects_nan);
    assert_ne!(
        op.def.meaning(),
        Op::opaque(
            "unreadable",
            1,
            [5; 32],
            [7; 32],
            vec![token.clone()],
            token.clone()
        )
        .def
        .meaning()
    );
    let start = b.op(Op::builtin("input", token, 0), &[]);
    let x = b.op(op.clone(), &[start]);
    let y = b.op(op.clone(), &[x]);
    let r = b.region(&[], &[y]);
    let used = b.dependencies(r).unwrap();
    let leaf = &used[&("unreadable".into(), 1)];
    assert_eq!((&leaf.definition, leaf.flow), (&op.def, InfoFlow::Opaque));
    let mut a = Arena::default();
    let id = a.intern(&b, r).unwrap();
    let v = a.read(id).unwrap();
    assert_ne!(v.class(1), v.class(2));
    assert!(a.meanings(id, true).is_err());
    assert!(b.encode(r).is_err());
    let nested = b.apply(op, &[r], &[start]);
    assert!(a.intern(&b, nested).is_err());
}
