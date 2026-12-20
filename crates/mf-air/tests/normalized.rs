use mf_air::*;
fn n() -> Dim {
    Dim::Var("N".into())
}
fn a(x: Dim, y: Dim) -> Dim {
    Dim::Add(Box::new(x), Box::new(y))
}
fn m(k: i64, x: Dim) -> Dim {
    Dim::Scale(k, Box::new(x))
}
fn check(x: Dim, y: Dim, want: bool) {
    let mut b = AirBuilder::new();
    let i = b.op(Op::builtin("input", Type::f32([x.clone()]), 0), &[]);
    let o = b.op(Op::builtin("neg", Type::f32([y.clone()]), 0), &[i]);
    let mut ar = Arena::default();
    let got = ar.intern(&b, o);
    assert_eq!(got.is_ok(), want);
    if !want {
        assert_eq!(ar.node_count(), 0)
    }
}
#[test]
fn negative_constant() {
    let p = a(n(), m(-1, n()));
    let z = m(-1, Dim::Lit(1));
    check(a(p.clone(), z.clone()), a(z, p), false)
}
#[test]
fn signed_simplification() {
    let p = a(n(), m(-1, n()));
    check(a(p.clone(), Dim::Lit(1)), Dim::Lit(1), true)
}
#[test]
fn mod_zero() {
    let p = n().modulo(1).unwrap();
    let z = m(-1, Dim::Lit(1));
    check(a(p.clone(), z.clone()), a(z, p), false)
}
#[test]
fn huge_constant() {
    let p = a(n(), m(-1, n()));
    let z = m(i64::MAX, Dim::Lit(4));
    check(a(p.clone(), z.clone()), a(z, p), false)
}
#[test]
fn affine_opaque() {
    for k in [2, 3] {
        let mut b = AirBuilder::new();
        let t = Type::Token("foreign".into());
        let tok = b.op(Op::builtin("input", t.clone(), 0), &[]);
        let x = b.op(Op::builtin("input", Type::f32([a(n(), n())]), 1), &[]);
        let o = Op::opaque(
            "example.foreign",
            1,
            [1; 32],
            [3; 32],
            vec![t.clone(), Type::f32([m(k, n())])],
            t,
        );
        let end = b.op(o, &[tok, x]);
        assert_eq!(b.validate(end).is_ok(), k == 2)
    }
}

#[test]
fn normalized_volume_and_bytes() {
    for dims in [
        vec![a(a(n(), m(-1, n())), m(i64::MAX, Dim::Lit(1)))],
        vec![
            a(a(n(), m(-1, n())), Dim::Lit(u32::MAX)),
            Dim::Lit(u32::MAX),
            Dim::Lit(2),
        ],
    ] {
        let mut b = AirBuilder::new();
        let x = b.op(Op::builtin("input", Type::f32(dims), 0), &[]);
        let mut arena = Arena::default();
        assert_eq!(arena.intern(&b, x), Err(Error::Limit));
        assert_eq!(arena.node_count(), 0)
    }
}
