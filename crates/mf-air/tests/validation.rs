use mf_air::*;

#[test]
fn invalid_graph_preserves_store() {
    let mut a = Arena::default();
    let mut b = AirBuilder::new();
    let ty = Type::f32([]);
    let x = b.op(Op::builtin("input", ty.clone(), 0), &[]);
    let id = a.intern(&b, x).unwrap();
    let old = a.read(id).unwrap();
    let before = a.node_count();
    let y = b.op(Op::builtin("input", Type::f32([Dim::Lit(7)]), 1), &[]);
    let invalid = b.op(Op::builtin("add", ty.clone(), 0), &[x, y]);
    assert!(a.intern(&b, invalid).is_err());
    assert_eq!(before, a.node_count());
    assert_eq!(a.read(id).unwrap(), old);
    let cycle = b.op(Op::builtin("neg", ty.clone(), 0), &[3]);
    assert!(matches!(
        a.intern(&b, cycle),
        Err(Error::Invalid(
            "use explicit carry and delay instead of a cycle"
        ))
    ));
    let broken = b.op(Op::builtin("neg", ty, 0), &[usize::MAX]);
    assert!(a.intern(&b, broken).is_err());
    assert_eq!(before, a.node_count());
}

#[test]
fn late_edit_failure_publishes_nothing() {
    let mut a = Arena::default();
    let mut b = AirBuilder::new();
    let ty = Type::f32([]);
    let x = b.op(Op::builtin("input", ty.clone(), 0), &[]);
    let z = b.op(Op::builtin("neg", ty.clone(), 0), &[x]);
    let r = b.region(&[], &[z]);
    let id = a.intern(&b, r).unwrap();
    let before = (a.read(id).unwrap(), a.node_count());
    let mut other = AirBuilder::new();
    let free = other.op(Op::builtin("param", ty.clone(), 3), &[]);
    let wrong = other.op(Op::builtin("neg", ty, 0), &[free]);
    assert!(a.replace(id, &[0, 0], (&other, wrong)).is_err());
    assert_eq!((a.read(id).unwrap(), a.node_count()), before);
}
#[test]
fn affine_keys_and_terminal_tokens() {
    let mut b = AirBuilder::new();
    let k = Type::Key("threefry2x32".into(), 1);
    let x = b.op(Op::builtin("input", k.clone(), 0), &[]);
    let pair = b.op(
        Op::builtin("tuple", Type::Tuple(vec![k.clone(), k]), 0),
        &[x, x],
    );
    assert!(b.validate(pair).is_err());
    let token = Type::Token("log".into());
    let t = b.op(Op::builtin("input", token.clone(), 1), &[]);
    let mut effect = Op::builtin("emit", token, 0);
    effect.def.effect = "visible(log)".into();
    let out = b.op(effect, &[t]);
    let drop = b.op(Op::builtin("discard", Type::f32([]), 0), &[out]);
    let r = b.region(&[], &[drop]);
    assert!(b.validate(r).is_err());
}
#[test]
fn incompatible_precision_and_free_capture() {
    let mut b = AirBuilder::new();
    let ty = Type::f32([]);
    let mut low = Op::builtin(
        "input",
        Type::Scalar(Precision {
            requested: DType::BF16,
            floor: None,
            unit: None,
        }),
        0,
    );
    low.role = Role::Decay;
    let n = b.op(low, &[]);
    assert!(b.validate(n).is_err());
    let x = b.op(Op::builtin("input", ty.clone(), 1), &[]);
    let free = b.region(&[], &[x]);
    let y = b.apply(Op::builtin("call", ty, 0), &[free], &[]);
    assert!(b.validate(y).is_err());
}
#[test]
fn repeated_yield_and_unordered_fault() {
    let mut b = AirBuilder::new();
    let key = b.op(Op::builtin("input", Type::Key("rbg".into(), 1), 0), &[]);
    let twice = b.region(&[], &[key, key]);
    assert!(b.validate(twice).is_err());
    let mut fault = Op::builtin("fault", Type::f32([]), 0);
    fault.def.effect = "may-fail".into();
    let f = b.op(fault, &[]);
    assert!(b.validate(f).is_err());
}

#[test]
fn unused_visible_occurrence_cannot_disappear() {
    let mut b = AirBuilder::new();
    let t = Type::Token("log".into());
    let start = b.op(Op::builtin("input", t.clone(), 1), &[]);
    let mut write = Op::builtin("emit", t, 0);
    write.def.effect = "visible(log)".into();
    b.op(write, &[start]);
    let value = b.op(Op::builtin("const", Type::f32([]), 0), &[]);
    let root = b.region(&[], &[value]);
    assert!(b.validate(root).is_err());
}
