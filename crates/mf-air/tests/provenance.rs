use mf_air::*;
fn f() -> Type {
    Type::f32([])
}
fn token(c: &str) -> Type {
    Type::Token(c.into())
}
fn input(b: &mut AirBuilder, ty: Type, i: u32) -> usize {
    b.op(Op::builtin("input", ty, i), &[])
}
fn send(b: &mut AirBuilder, ty: Type, args: &[usize], effect: &str) -> usize {
    let mut op = Op::builtin("emit", ty, 0);
    op.def.effect = effect.into();
    b.op(op, args)
}
#[test]
fn every_declared_channel() {
    for effect in [
        "visible(log),visible(audit)",
        "visible(log),visible(log)",
        "visible(log),visible(",
    ] {
        let mut b = AirBuilder::new();
        let t = input(&mut b, token("log"), 0);
        let n = send(&mut b, token("log"), &[t], effect);
        assert!(b.validate(n).is_err());
    }
    let mut b = AirBuilder::new();
    let log = input(&mut b, token("log"), 0);
    let audit = input(&mut b, token("audit"), 1);
    let n = send(
        &mut b,
        Type::Tuple(vec![token("audit"), token("log")]),
        &[log, audit],
        "visible(log),visible(audit)",
    );
    b.validate(n).unwrap();
}
#[test]
fn source_cannot_be_visible() {
    for name in ["input", "const", "param"] {
        let mut b = AirBuilder::new();
        let mut op = Op::builtin(name, f(), 0);
        op.def.effect = "visible(log)".into();
        let n = b.op(op, &[]);
        let root = b.region(&[f()], &[n]);
        assert!(b.validate(root).is_err());
    }
}
#[test]
fn pure_emit_fails_with_valid_token_ports() {
    let mut b = AirBuilder::new();
    let t = input(&mut b, token("log"), 0);
    let e = send(&mut b, token("log"), &[t], "pure");
    assert!(b.validate(e).is_err());
}
#[test]
fn each_token_formal_needs_its_own_chain() {
    for spare in [true, false] {
        let mut b = AirBuilder::new();
        let t = token("log");
        let source = if spare {
            input(&mut b, t.clone(), 1)
        } else {
            b.op(Op::builtin("param", t.clone(), 0), &[])
        };
        let params = vec![t; if spare { 1 } else { 2 }];
        let root = b.region(&params, &[source]);
        assert!(b.validate(root).is_err());
    }
}
#[test]
fn nested_token_passthrough() {
    let mut b = AirBuilder::new();
    let t = token("log");
    let p = b.op(Op::builtin("param", t.clone(), 0), &[]);
    let pair = b.op(Op::builtin("tuple", Type::Tuple(vec![t.clone()]), 0), &[p]);
    let out = b.op(Op::builtin("proj", t.clone(), 0), &[pair]);
    let body = b.region(std::slice::from_ref(&t), &[out]);
    let x = input(&mut b, t.clone(), 0);
    let cond = input(&mut b, Type::boolean(), 1);
    let mut choose = Op::builtin("cond", t.clone(), 0);
    choose.control = Some(Control::Cond);
    let n = b.apply(choose, &[body, body], &[cond, x]);
    let call = b.apply(Op::builtin("call", t, 0), &[body], &[n]);
    b.validate(call).unwrap();
}
fn state() -> Type {
    Type::State(Box::new(f()))
}
fn slot(b: &mut AirBuilder) -> usize {
    let mut op = Op::builtin("state_in", state(), 0);
    op.role = Role::State("A".into());
    b.op(op, &[])
}
fn finish(b: &mut AirBuilder, s: usize, name: &str) -> usize {
    let reset = b.op(Op::builtin("const", f(), 0), &[]);
    let mut op = Op::builtin("state_out", state(), 0);
    op.role = Role::State(name.into());
    op.control = Some(Control::State { delay: 1 });
    b.op(op, &[s, reset])
}
#[test]
fn unequal_roles_equal_types() {
    let mut b = AirBuilder::new();
    let s = slot(&mut b);
    let root = finish(&mut b, s, "B");
    assert!(b.validate(root).is_err());
}
#[test]
fn state_cannot_escape_unfinished() {
    let mut b = AirBuilder::new();
    let s = slot(&mut b);
    assert!(b.validate(s).is_err());
    let x = input(&mut b, f(), 0);
    assert!(b.validate(x).is_err());
    let r = b.region(&[], &[s]);
    assert!(b.validate(r).is_err());
    // Now another design reads the state, and that one is refused for it.
    assert_eq!(b.validate(x), Ok(()));
}
#[test]
fn projecting_data_cannot_drop_state() {
    let mut b = AirBuilder::new();
    let s = slot(&mut b);
    let x = input(&mut b, f(), 0);
    let tuple = b.op(
        Op::builtin("tuple", Type::Tuple(vec![state(), f()]), 0),
        &[s, x],
    );
    let y = b.op(Op::builtin("proj", f(), 1), &[tuple]);
    assert!(b.validate(y).is_err());
}
#[test]
fn projection_preserves_state_origin() {
    for name in ["B", "A"] {
        let mut b = AirBuilder::new();
        let s = slot(&mut b);
        let pair = b.op(Op::builtin("tuple", Type::Tuple(vec![state()]), 0), &[s]);
        let mut proj = Op::builtin("proj", state(), 0);
        proj.role = Role::State(name.into());
        let y = b.op(proj, &[pair]);
        let n = finish(&mut b, y, name);
        assert_eq!(b.validate(n).is_ok(), name == "A");
    }
}
#[test]
fn scan_preserves_state_origin() {
    for name in ["B", "A"] {
        let mut b = AirBuilder::new();
        let s = slot(&mut b);
        let xs = input(&mut b, Type::f32([Dim::Lit(3)]), 1);
        let p = b.op(Op::builtin("param", state(), 0), &[]);
        let body = b.region(&[state(), f()], &[p]);
        let mut scan = Op::builtin("scan", state(), 0);
        scan.control = Some(Control::Scan {
            carry: 1,
            steps: Dim::Lit(3),
            axis: 0,
            reverse: false,
        });
        let carry = b.apply(scan, &[body], &[s, xs]);
        let root = finish(&mut b, carry, name);
        assert_eq!(b.validate(root).is_ok(), name == "A");
    }
}
fn selector(swap: bool, mechanism: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let left = input(&mut b, f(), 0);
    let right = input(&mut b, f(), 1);
    let first = b.op(Op::builtin("param", f(), 0), &[]);
    let body = b.region(&[f(), f()], &[first]);
    let mut call = Op::builtin("call", f(), 0);
    if mechanism {
        call.role = Role::mechanism("slot", InfoFlow::Tokenwise)
    }
    let args = if swap { [right, left] } else { [left, right] };
    let n = b.apply(call, &[body], &args);
    let root = b.region(&[], &[n]);
    (b, root)
}
#[test]
fn selector_allows_ordinary_rewiring() {
    let (b, r) = selector(false, false);
    let mut a = Arena::default();
    let id = a.intern(&b, r).unwrap();
    let (changed, q) = selector(true, false);
    for path in [&[][..], &[0][..]] {
        let changed_id = a.replace(id, path, (&changed, q - path.len())).unwrap();
        assert_ne!(a.read(id), a.read(changed_id));
    }
    a.replace(id, &[], (&b, r)).unwrap();
}
#[test]
fn ordinary_edits_in_enclosing_region() {
    let mut b = AirBuilder::new();
    let x = input(&mut b, f(), 0);
    let y = input(&mut b, f(), 1);
    let n = b.op(Op::builtin("neg", f(), 0), &[x]);
    let r = b.region(&[], &[n]);
    let mut a = Arena::default();
    let id = a.intern(&b, r).unwrap();
    for path in [&[0][..], &[0, 0][..]] {
        let changed_id = a.replace(id, path, (&b, y)).unwrap();
        assert_ne!(a.read(id), a.read(changed_id));
    }
}
#[test]
fn mechanism_slot_requires_call() {
    let (b, r) = selector(false, true);
    let mut a = Arena::default();
    let id = a.intern(&b, r).unwrap();
    let mut c = AirBuilder::new();
    let mut op = Op::builtin("const", f(), 0);
    op.role = Role::mechanism("slot", InfoFlow::Tokenwise);
    let n = c.op(op, &[]);
    assert!(a.replace(id, &[0], (&c, n)).is_err());
}
#[test]
fn state_cannot_be_relabelled_then_restored() {
    let mut b = AirBuilder::new();
    let s = slot(&mut b);
    let pair = b.op(Op::builtin("tuple", Type::Tuple(vec![state()]), 0), &[s]);
    let mut proj = Op::builtin("proj", state(), 0);
    proj.role = Role::State("other".into());
    let p = b.op(proj, &[pair]);
    let pair = b.op(Op::builtin("tuple", Type::Tuple(vec![state()]), 0), &[p]);
    let mut proj = Op::builtin("proj", state(), 0);
    proj.role = Role::State("A".into());
    let q = b.op(proj, &[pair]);
    let out = finish(&mut b, q, "A");
    assert!(b.validate(out).is_err());
}
#[test]
fn ordinary_nested_call_can_rewire_formals() {
    fn graph(swap: bool) -> (AirBuilder, usize) {
        let mut b = AirBuilder::new();
        let x = input(&mut b, f(), 0);
        let y = input(&mut b, f(), 1);
        let p = b.op(Op::builtin("param", f(), 0), &[]);
        let q = b.op(Op::builtin("param", f(), 1), &[]);
        let pair = b.op(
            Op::builtin("tuple", Type::Tuple(vec![f(), f()]), 0),
            &[p, q],
        );
        let first = b.op(Op::builtin("proj", f(), 0), &[pair]);
        let inner = b.region(&[f(), f()], &[first]);
        let call = b.apply(Op::builtin("call", f(), 0), &[inner], &[p, q]);
        let outer = b.region(&[f(), f()], &[call]);
        let args = if swap { [y, x] } else { [x, y] };
        let n = b.apply(Op::builtin("call", f(), 0), &[outer], &args);
        let r = b.region(&[], &[n]);
        (b, r)
    }
    let (b, r) = graph(false);
    let (c, q) = graph(true);
    let mut a = Arena::default();
    let id = a.intern(&b, r).unwrap();
    let changed_id = a.replace(id, &[], (&c, q)).unwrap();
    assert_ne!(a.read(id), a.read(changed_id));
    let changed_id = a.replace(id, &[0], (&c, q - 1)).unwrap();
    assert_ne!(a.read(id), a.read(changed_id));
}
