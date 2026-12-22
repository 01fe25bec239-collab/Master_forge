use mf_air::*;
fn f() -> Type {
    Type::f32([])
}
fn v(n: u32) -> Type {
    Type::f32([Dim::Lit(n)])
}
fn key() -> Type {
    Type::Key("threefry2x32".into(), 1)
}
fn st() -> Type {
    Type::State(Box::new(f()))
}
fn input(b: &mut AirBuilder, t: Type, i: u32) -> usize {
    b.op(Op::builtin("input", t, i), &[])
}
fn param(b: &mut AirBuilder, t: Type, i: u32) -> usize {
    b.op(Op::builtin("param", t, i), &[])
}
fn constant(b: &mut AirBuilder, t: Type, i: u32) -> usize {
    b.op(Op::builtin("const", t, i), &[])
}
fn effect(b: &mut AirBuilder, name: &str, descriptor: &str, ty: Type, inputs: &[usize]) -> usize {
    let mut op = Op::builtin(name, ty, 0);
    op.def.effect = descriptor.into();
    b.op(op, inputs)
}
fn token(name: &str) -> Type {
    Type::Token(name.into())
}
fn state(b: &mut AirBuilder, name: &str, label: &str, args: &[usize]) -> usize {
    let mut op = Op::builtin(name, st(), 0);
    op.role = Role::State(label.into());
    if name == "state_out" {
        op.control = Some(Control::State { delay: 1 })
    }
    b.op(op, args)
}
fn scan(b: &mut AirBuilder, ty: Type, n: usize, body: usize, args: &[usize]) -> usize {
    let mut op = Op::builtin("scan", ty, 0);
    op.control = Some(Control::Scan {
        steps: Dim::Lit(3),
        axis: 0,
        carry: n,
        reverse: false,
    });
    b.apply(op, &[body], args)
}
fn compare_edit(allowed: bool, old: (AirBuilder, usize), new: (AirBuilder, usize)) {
    let mut arena = Arena::default();
    let id = arena.intern(&old.0, old.1).unwrap();
    new.0.validate(new.1).unwrap();
    let before = (arena.read(id), arena.used(), arena.node_count());
    let result = arena.replace(id, &[], (&new.0, new.1));
    if allowed {
        let changed = arena.read(result.unwrap()).unwrap();
        assert_ne!(changed, before.0.clone().unwrap());
        assert_eq!(arena.read(id), before.0);
        return;
    }
    assert!(result.is_err());
    assert_eq!(before, (arena.read(id), arena.used(), arena.node_count()));
}
#[test]
fn selector_domains() {
    // A float selects by its value. An integer does not.
    let integer = Type::Scalar(Precision {
        requested: DType::I32,
        floor: None,
        unit: None,
    });
    for (ty, selects) in [(integer, false), (f(), true), (v(1), true)] {
        let mut b = AirBuilder::new();
        let x = input(&mut b, ty.clone(), 0);
        let mut direct = b.clone();
        let n = direct.op(Op::builtin("where", ty.clone(), 0), &[x, x, x]);
        assert_eq!(direct.validate(n).is_ok(), selects);
        let flag = input(&mut b, Type::boolean(), 1);
        let n = b.op(Op::builtin("where", ty, 0), &[flag, x, x]);
        b.validate(n).unwrap();
    }
    // Without elements there is nothing to choose one by one.
    for ty in [
        Type::Opaque("str".into(), [0; 32]),
        Type::Tuple(vec![f(), v(1)]),
        Type::Tuple(vec![]),
    ] {
        let mut b = AirBuilder::new();
        let flag = input(&mut b, Type::boolean(), 0);
        let x = input(&mut b, ty.clone(), 1);
        let y = input(&mut b, ty.clone(), 2);
        let n = b.op(Op::builtin("where", ty, 0), &[flag, x, y]);
        assert_eq!(
            b.validate(n),
            Err(Error::Invalid(
                "where chooses between elements of arrays, not whole tuple or opaque values, apply it to each array"
            ))
        );
    }
}
#[test]
fn native_literal_bits() {
    for (dtype, bits) in [
        (DType::Bool, 9),
        (DType::Bool, 2),
        (DType::U8, 256),
        (DType::F16, 65536),
    ] {
        let mut b = AirBuilder::new();
        let x = constant(
            &mut b,
            Type::Scalar(Precision {
                requested: dtype,
                floor: None,
                unit: None,
            }),
            bits,
        );
        assert!(b.validate(x).is_err());
    }
}
#[test]
fn declared_ports_precede_representation() {
    for (count, arity, ty, ok) in [
        (0, 1, v(1), false),
        (2, 1, v(1), false),
        (2, 2, Type::Tuple(vec![v(1), v(2)]), false),
        (2, 2, Type::Tuple(vec![v(1), v(1)]), true),
        (2, 2, v(u32::MAX), true),
    ] {
        let mut b = AirBuilder::new();
        let a = input(&mut b, v(1), 0);
        let mut op = Op::builtin("example.ports", ty, 0);
        op.external = true;
        op.def.external_outputs = Some(arity);
        op.def.rule = "(f32,f32)->(f32,f32) elementwise".into();
        let root = b.op(op, &vec![a; count]);
        assert_eq!(b.validate(root).is_ok(), ok);
        if !ok {
            assert!(b.encode_segment(root).is_err())
        }
    }
}
#[test]
fn effect_descriptors_are_closed() {
    for desc in [
        "visible(evt),bogus(audit)",
        "visible(evt),",
        "visible(evt),pure",
    ] {
        let mut b = AirBuilder::new();
        let t = input(&mut b, token("evt"), 0);
        let w = effect(&mut b, "emit", desc, token("evt"), &[t]);
        assert!(b.validate(w).is_err())
    }
}
#[test]
fn effects_need_an_order() {
    for ordered in [false, true] {
        let mut b = AirBuilder::new();
        let log = input(&mut b, token("log"), 0);
        let strict = input(&mut b, token("strict"), 1);
        let write = effect(&mut b, "emit", "visible(log)", token("log"), &[log]);
        let root = if ordered {
            effect(
                &mut b,
                "fault",
                "may-fail",
                Type::Tuple(vec![token("log"), token("strict")]),
                &[write, strict],
            )
        } else {
            let fault = effect(&mut b, "fault", "may-fail", token("strict"), &[strict]);
            b.region(&[], &[write, fault])
        };
        assert_eq!(b.validate(root).is_ok(), ordered)
    }
}
#[test]
fn nested_effects_need_an_order() {
    let mut b = AirBuilder::new();
    let terms = ["log", "audit"].map(|name| {
        let t = token(name);
        let x = input(&mut b, t.clone(), u32::from(name == "audit"));
        let p = param(&mut b, t.clone(), 0);
        let n = if name == "log" {
            effect(&mut b, "emit", "visible(log)", t.clone(), &[p])
        } else {
            effect(&mut b, "fault", "may-fail", t.clone(), &[p])
        };
        let r = b.region(std::slice::from_ref(&t), &[n]);
        b.apply(Op::builtin("call", t, 0), &[r], &[x])
    });
    let r = b.region(&[], &terms);
    assert_eq!(
        b.validate(r),
        Err(Error::Invalid(
            "sequence conflicting effects across channels"
        ))
    );
}
fn legacy_scan(initial: u32, element: u32, result: u32, attr: u32) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let x = input(&mut b, v(initial), 0);
    let xs = input(&mut b, v(3), 1);
    let y = constant(&mut b, v(result), 0);
    let body = b.region(&[v(1), v(element)], &[y]);
    let mut op = Op::builtin("scan", v(u32::MAX), 0);
    op.words[1] = attr;
    let n = b.apply(op, &[body], &[x, xs]);
    (b, n)
}
#[test]
fn legacy_attribute_is_zero() {
    for attr in [0, 1, 8, u32::MAX] {
        let (b, n) = legacy_scan(1, 1, 1, attr);
        assert_eq!(b.ordered(n).is_ok(), attr == 0)
    }
}
#[test]
fn legacy_element() {
    let (b, n) = legacy_scan(1, 2, 1, 0);
    assert!(b.validate(n).is_err())
}
#[test]
fn legacy_initial() {
    let (b, n) = legacy_scan(2, 1, 1, 0);
    assert!(b.validate(n).is_err())
}
#[test]
fn legacy_yield() {
    let (b, n) = legacy_scan(1, 1, 2, 0);
    assert!(b.validate(n).is_err())
}
fn predicate(width: u32, compare: bool) -> Result<(), Error> {
    let mut b = AirBuilder::new();
    let x = input(&mut b, v(1), 0);
    let p = param(&mut b, v(1), 0);
    let c = constant(&mut b, v(width), 0);
    let flag = if compare {
        b.op(Op::builtin("lt", v(width), 0), &[c, c])
    } else {
        c
    };
    let test = b.region(&[v(1)], &[flag]);
    let body = b.region(&[v(1)], &[p]);
    let root = b.apply(Op::builtin("while", v(u32::MAX), 0), &[test, body], &[x]);
    b.validate(root)
}
#[test]
fn legacy_predicate_width() {
    assert!(predicate(2, true).is_err());
    predicate(1, true).unwrap()
}
#[test]
fn legacy_predicate_source() {
    assert!(predicate(1, false).is_err())
}
#[test]
fn scan_without_carry() {
    let mut b = AirBuilder::new();
    let seq = input(&mut b, v(3), 0);
    let p = param(&mut b, f(), 0);
    let body = b.region(&[f()], &[p]);
    let n = scan(&mut b, v(3), 0, body, &[seq]);
    assert!(b.validate(n).is_err())
}
#[test]
fn state_label_survives_substitution() {
    for label in ["A", "B"] {
        let mut b = AirBuilder::new();
        let start = state(&mut b, "state_in", "A", &[]);
        let seq = input(&mut b, v(3), 1);
        let p = param(&mut b, st(), 0);
        let pair = b.op(Op::builtin("tuple", Type::Tuple(vec![st()]), 0), &[p]);
        let mut proj = Op::builtin("proj", st(), 0);
        proj.role = Role::State(label.into());
        let y = b.op(proj, &[pair]);
        let body = b.region(&[st(), f()], &[y]);
        let c = scan(&mut b, st(), 1, body, &[start, seq]);
        let reset = constant(&mut b, f(), 0);
        let n = state(&mut b, "state_out", "A", &[c, reset]);
        assert_eq!(b.validate(n).is_ok(), label == "A")
    }
}
fn finished() -> (AirBuilder, usize, usize) {
    let mut b = AirBuilder::new();
    let start = state(&mut b, "state_in", "A", &[]);
    let reset = constant(&mut b, f(), 0);
    let n = state(&mut b, "state_out", "A", &[start, reset]);
    (b, n, reset)
}
#[test]
fn finished_state_is_terminal() {
    let (mut b, n, _) = finished();
    let r = b.region(&[], &[n]);
    b.validate(r).unwrap();
    let seq = input(&mut b, v(3), 1);
    let p = param(&mut b, st(), 0);
    let body = b.region(&[st(), f()], &[p]);
    let root = scan(&mut b, st(), 1, body, &[n, seq]);
    assert!(b.validate(root).is_err());
}
#[test]
fn second_state_output() {
    let (mut b, n, reset) = finished();
    let again = state(&mut b, "state_out", "A", &[n, reset]);
    assert!(b.validate(again).is_err())
}
#[test]
fn state_carries_cannot_swap_back() {
    let mut b = AirBuilder::new();
    let [x, y] = ["a", "b"].map(|s| state(&mut b, "state_in", s, &[]));
    let seq = input(&mut b, v(3), 2);
    let swapped = [1, 0].map(|i| param(&mut b, st(), i));
    let body = b.region(&[st(), st(), f()], &swapped);
    let carried = scan(&mut b, Type::Tuple(vec![st(), st()]), 2, body, &[x, y, seq]);
    let z = constant(&mut b, f(), 0);
    let outputs = [("a", 1), ("b", 0)].map(|(s, i)| {
        let p = b.op(Op::builtin("proj", st(), i), &[carried]);
        state(&mut b, "state_out", s, &[p, z])
    });
    let r = b.region(&[], &outputs);
    assert!(b.validate(r).is_err())
}
fn branch(t: Type, indices: [u32; 2], alias: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let flag = input(&mut b, Type::boolean(), 0);
    let x = input(&mut b, t.clone(), 1);
    let y = if alias {
        x
    } else {
        input(&mut b, t.clone(), 2)
    };
    let regions = indices.map(|i| {
        let p = param(&mut b, t.clone(), i);
        b.region(&[t.clone(), t.clone()], &[p])
    });
    let mut op = Op::builtin("cond", t, 0);
    op.control = Some(Control::Cond);
    let n = b.apply(op, &regions, &[flag, x, y]);
    let root = b.region(&[], &[n]);
    (b, root)
}
#[test]
fn affine_alternatives() {
    for alias in [false, true] {
        let (b, n) = branch(key(), [0, 1], alias);
        assert_eq!(b.validate(n).is_ok(), !alias)
    }
}
#[test]
fn second_branch_mapping() {
    compare_edit(true, branch(f(), [0, 0], false), branch(f(), [0, 1], false))
}
#[test]
fn ordered_alternatives() {
    compare_edit(true, branch(f(), [0, 1], false), branch(f(), [1, 0], false))
}
#[test]
fn split_port_mapping() {
    let build = |port| {
        let mut b = AirBuilder::new();
        let k = input(&mut b, key(), 0);
        let pair = b.op(
            Op::builtin("rng_split", Type::Tuple(vec![key(), key()]), 2),
            &[k],
        );
        let y = b.op(Op::builtin("proj", key(), port), &[pair]);
        let root = b.region(&[], &[y]);
        (b, root)
    };
    compare_edit(true, build(0), build(1))
}
#[test]
fn loop_transfer_mapping() {
    let build = |pass| {
        let mut b = AirBuilder::new();
        let init = input(&mut b, f(), 0);
        let xs = input(&mut b, v(3), 1);
        let y = if pass {
            param(&mut b, f(), 0)
        } else {
            constant(&mut b, f(), 0)
        };
        let body = b.region(&[f(), f()], &[y]);
        let n = scan(&mut b, f(), 1, body, &[init, xs]);
        let r = b.region(&[], &[n]);
        (b, r)
    };
    compare_edit(true, build(true), build(false))
}
#[test]
fn empty_mechanism_slot() {
    let build = |call| {
        let mut b = AirBuilder::new();
        let r = b.region(&[], &[]);
        let mut op = Op::builtin(if call { "call" } else { "const" }, Type::Tuple(vec![]), 0);
        op.role = Role::mechanism("gate", InfoFlow::Tokenwise);
        let x = if call {
            b.apply(op, &[r], &[])
        } else {
            b.op(op, &[])
        };
        (b, x)
    };
    compare_edit(false, build(true), build(false))
}
#[test]
fn empty_role_mismatch() {
    let build = |role| {
        let mut b = AirBuilder::new();
        let mut op = Op::builtin("tuple", Type::Tuple(vec![]), 0);
        op.role = role;
        let x = b.op(op, &[]);
        (b, x)
    };
    let (b, n) = build(Role::Value);
    let (c, m) = build(Role::Metric);
    let mut a = Arena::default();
    let id = a.intern(&b, n).unwrap();
    assert_eq!(
        a.replace(id, &[], (&c, m)),
        Err(Error::Invalid("match the replacement port type and role"))
    );
}
#[test]
fn publication_binding_error_surfaces() {
    let mut b = AirBuilder::new();
    let x = input(&mut b, f(), 0);
    let mut a = Arena::default();
    let id = a.intern(&b, x).unwrap();
    let before = (a.read(id), a.node_count(), a.used());
    let mut op = Op::builtin("input", f(), 0);
    op.def.numerics = Numerics::Opaque;
    let bad = b.op(op, &[]);
    b.validate(bad).unwrap();
    assert_eq!(a.replace(id, &[], (&b, bad)), Err(Error::Binding));
    assert_eq!(before, (a.read(id), a.node_count(), a.used()));
}
#[test]
fn duplicate_channel_inputs() {
    let mut b = AirBuilder::new();
    let xs = [0, 1].map(|i| input(&mut b, token("log"), i));
    let r = b.region(&[], &xs);
    assert!(b.validate(r).is_err())
}
#[test]
fn duplicate_key_inputs() {
    let mut b = AirBuilder::new();
    let xs = [0, 0].map(|i| input(&mut b, key(), i));
    let r = b.region(&[], &xs);
    assert!(b.validate(r).is_err())
}
#[test]
fn fold_preserves_scheme() {
    let mut b = AirBuilder::new();
    let k = input(&mut b, key(), 0);
    let d = input(
        &mut b,
        Type::Scalar(Precision {
            requested: DType::U32,
            floor: None,
            unit: None,
        }),
        1,
    );
    let n = b.op(
        Op::builtin("fold_in", Type::Key("rbg".into(), 1), 0),
        &[k, d],
    );
    assert!(b.validate(n).is_err())
}
#[test]
fn trivial_symbolic_identities() {
    let n = Dim::Var("N".into());
    for d in [
        Dim::Scale(1, Box::new(n.clone())),
        Dim::Add(Box::new(n.clone()), Box::new(Dim::Lit(0))),
        n.clone().floor_div(1).unwrap(),
    ] {
        let mut b = AirBuilder::new();
        let x = input(&mut b, Type::f32([d]), 0);
        let t = Type::f32([n.clone()]);
        let p = param(&mut b, t.clone(), 0);
        let body = b.region(std::slice::from_ref(&t), &[p]);
        let root = b.apply(Op::builtin("call", t, 0), &[body], &[x]);
        b.validate(root).unwrap()
    }
}
#[test]
fn singleton_product() {
    let mut b = AirBuilder::new();
    let factor = BoundedDim {
        name: "N".into(),
        min: 2,
        max: 2,
    };
    let x = input(&mut b, Type::f32([Dim::Product(factor.clone(), factor)]), 0);
    let y = b.op(Op::builtin("neg", v(4), 0), &[x]);
    b.validate(y).unwrap()
}
#[test]
fn later_constraints_apply_to_earlier_ports() {
    let mut b = AirBuilder::new();
    let x = input(&mut b, Type::f32([Dim::Var("N".into())]), 0);
    let y = b.op(Op::builtin("neg", v(2), 0), &[x]);
    let factor = BoundedDim {
        name: "N".into(),
        min: 2,
        max: 2,
    };
    let z = input(&mut b, Type::f32([Dim::Product(factor.clone(), factor)]), 1);
    let r = b.region(&[], &[y, z]);
    b.validate(r).unwrap()
}
#[test]
fn bounded_chain_edit() {
    let mut b = AirBuilder::new();
    let mut x = constant(&mut b, f(), 0);
    let mut path = vec![];
    for i in 0..600 {
        let y = input(&mut b, f(), i);
        x = b.op(Op::builtin("add", f(), 0), &[x, y]);
        path.push(0)
    }
    let mut arena = Arena::with_limit(10 * 1024 * 1024);
    let id = arena.intern(&b, x).unwrap();
    let peak = arena.peak();
    let snapshot = arena.read(id).unwrap();
    let mut c = AirBuilder::new();
    let y = constant(&mut c, f(), 1);
    assert_eq!(arena.replace(id, &path, (&c, y)), Err(Error::Limit));
    assert_eq!(arena.read(id).unwrap(), snapshot);
    assert!(arena.peak() <= arena.limit());
    assert_eq!(
        arena.peak(),
        peak,
        "reject before reserving partial summaries"
    );
}
