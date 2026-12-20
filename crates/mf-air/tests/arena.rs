use mf_air::*;
fn pair() -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let op = Op::builtin("const", Type::f32([]), 0);
    let x = b.op(op.clone(), &[]);
    let y = b.op(op, &[]);
    b.bind(x, [1; 32]).unwrap();
    b.bind(y, [2; 32]).unwrap();
    let r = b.region(&[], &[x, y]);
    (b, r)
}
#[test]
fn shared_class_separate_sites() {
    let (b, r) = pair();
    let mut a = Arena::default();
    let id = a.intern(&b, r).unwrap();
    let graph = a.read(id).unwrap();
    assert_eq!(a.node_count(), 2);
    assert_eq!(graph.class(0), graph.class(1));
    assert_ne!(graph.derivative(0), graph.derivative(1));
    assert!(graph.unique_site(graph.class(0).unwrap()).is_err());
    assert!(graph.derivative(4).is_none());
}
#[test]
fn failed_deep_edit_is_atomic() {
    let (b, r) = pair();
    let mut a = Arena::default();
    let id = a.intern(&b, r).unwrap();
    let old = a.read(id).unwrap();
    let before = a.node_count();
    let mut replacement = AirBuilder::new();
    let new = replacement.op(Op::builtin("const", Type::f32([]), 1), &[]);
    assert!(a.replace(id, &[1, 0], (&replacement, new)).is_err());
    assert_eq!(a.node_count(), before);
    assert_eq!(a.read(id).unwrap(), old);
    let next = a.replace(id, &[1], (&replacement, new)).unwrap();
    assert_eq!(a.read(id).unwrap(), old);
    assert_ne!(a.read(next).unwrap().class(1), old.class(1));
}
