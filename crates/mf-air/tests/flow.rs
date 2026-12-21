use mf_air::*;
fn f() -> Type {
    Type::f32([])
}
fn token() -> Type {
    Type::Token("log".into())
}
fn key() -> Type {
    Type::Key("threefry2x32".into(), 1)
}
fn emit(ty: Type) -> Op {
    let mut o = Op::builtin("emit", ty, 0);
    o.def.effect = "visible(log)".into();
    o
}
#[test]
fn effect_requires_declared_channel() {
    let mut b = AirBuilder::new();
    let other = Type::Token("other".into());
    let t = b.op(Op::builtin("input", other.clone(), 0), &[]);
    let e = b.op(emit(other), &[t]);
    assert!(b.validate(e).is_err());
}
#[test]
fn lost_successor_cannot_be_replaced_by_another_token() {
    let mut b = AirBuilder::new();
    let t = b.op(Op::builtin("input", token(), 0), &[]);
    let spare = b.op(Op::builtin("input", token(), 1), &[]);
    let e = b.op(emit(Type::Tuple(vec![token(), f()])), &[t]);
    let data = b.op(Op::builtin("proj", f(), 1), &[e]);
    let r = b.region(&[], &[data, spare]);
    assert!(b.validate(r).is_err());
}
#[test]
fn terminal_parameter_required() {
    let mut b = AirBuilder::new();
    let x = b.op(Op::builtin("const", f(), 0), &[]);
    let n = b.region(&[token()], &[x]);
    assert!(b.validate(n).is_err());
}
#[test]
fn nonpure_classes_do_not_merge() {
    let mut b = AirBuilder::new();
    let t = b.op(Op::builtin("input", token(), 0), &[]);
    let mut a = Arena::default();
    let mut ids = vec![];
    for _ in 0..2 {
        let mut graph = b.clone();
        let e = graph.op(emit(token()), &[t]);
        let root = a.intern(&graph, e).unwrap();
        ids.push(a.read(root).unwrap().class(1))
    }
    assert_ne!(ids[0], ids[1]);
}
#[test]
fn edit_emit_data() {
    let mut b = AirBuilder::new();
    let t = b.op(Op::builtin("input", token(), 0), &[]);
    let x = b.op(Op::builtin("const", f(), 0), &[]);
    let e = b.op(emit(token()), &[t, x]);
    let r = b.region(&[], &[e]);
    let mut a = Arena::default();
    let root = a.intern(&b, r).unwrap();
    let mut c = AirBuilder::new();
    let y = c.op(Op::builtin("const", f(), 5), &[]);
    let next = a.replace(root, &[0, 1], (&c, y)).unwrap();
    assert_ne!(a.read(root).unwrap().text(), a.read(next).unwrap().text());
    let z = c.op(Op::builtin("input", token(), 0), &[]);
    // The new site can use fewer channels if it still returns the token.
    let pass = a.replace(root, &[0], (&c, z)).unwrap();
    assert_ne!(a.read(root), a.read(pass));
}
#[test]
fn region_ports_and_flow() {
    let mut b = AirBuilder::new();
    let x = b.op(Op::builtin("const", f(), 0), &[]);
    let r = b.region(&[], &[x]);
    let mut a = Arena::default();
    let root = a.intern(&b, r).unwrap();
    for change_type in [true, false] {
        let mut c = AirBuilder::new();
        let mut op = Op::builtin("const", if change_type { Type::boolean() } else { f() }, 0);
        if !change_type {
            op.role = Role::mechanism("global", InfoFlow::Global)
        }
        let y = c.op(op, &[]);
        let q = c.region(&[], &[y]);
        // An unclassified region can introduce a valid slot. Its output
        // must still match the original region signature.
        assert_eq!(a.replace(root, &[], (&c, q)).is_err(), change_type)
    }
}
#[test]
fn edit_requires_same_role() {
    let mut b = AirBuilder::new();
    let x = b.op(Op::builtin("const", f(), 0), &[]);
    let mut a = Arena::default();
    let root = a.intern(&b, x).unwrap();
    let mut op = Op::builtin("const", f(), 0);
    op.role = Role::Metric;
    let y = b.op(op, &[]);
    assert!(a.replace(root, &[], (&b, y)).is_err());
}
#[test]
fn no_implicit_random_source() {
    let mut b = AirBuilder::new();
    let n = b.op(Op::builtin("bernoulli", f(), 0), &[]);
    assert!(b.validate(n).is_err());
}
#[test]
fn arithmetic_on_keys() {
    let mut b = AirBuilder::new();
    let k = b.op(Op::builtin("input", key(), 0), &[]);
    let n = b.op(Op::builtin("neg", key(), 0), &[k]);
    assert!(b.validate(n).is_err());
}
#[test]
fn key_scheme_is_invariant() {
    let mut b = AirBuilder::new();
    let k = b.op(Op::builtin("input", key(), 0), &[]);
    let n = b.op(
        Op::builtin(
            "rng_split",
            Type::Tuple(vec![Type::Key("rbg".into(), 1)]),
            1,
        ),
        &[k],
    );
    assert!(b.validate(n).is_err());
}
#[test]
fn cannot_fabricate_key() {
    let mut b = AirBuilder::new();
    let n = b.op(Op::builtin("const", key(), 0), &[]);
    assert!(b.validate(n).is_err());
}
#[test]
fn state_provenance() {
    for ty in [f(), Type::State(Box::new(f()))] {
        let mut b = AirBuilder::new();
        let n = b.op(Op::builtin("state_in", ty, 0), &[]);
        assert!(b.validate(n).is_err());
    }
    let mut b = AirBuilder::new();
    let n = b.op(Op::builtin("const", Type::State(Box::new(f())), 0), &[]);
    assert!(b.validate(n).is_err());
}
fn scan(carry: Type, constant: Type) -> Result<(), Error> {
    let mut b = AirBuilder::new();
    let c = b.op(Op::builtin("input", carry.clone(), 0), &[]);
    let xs = b.op(Op::builtin("input", Type::f32([Dim::Lit(2)]), 1), &[]);
    let k = b.op(Op::builtin("input", constant.clone(), 2), &[]);
    let p = b.op(Op::builtin("param", carry.clone(), 0), &[]);
    let body = b.region(&[carry.clone(), f(), constant], &[p]);
    let mut op = Op::builtin("scan", carry, 0);
    op.control = Some(Control::Scan {
        steps: Dim::Lit(2),
        axis: 0,
        carry: 1,
        reverse: false,
    });
    let n = b.apply(op, &[body], &[c, xs, k]);
    b.validate(n)
}
#[test]
fn scan_carry_floor() {
    assert!(
        scan(
            Type::Scalar(Precision {
                requested: DType::BF16,
                floor: None,
                unit: None
            }),
            f()
        )
        .is_err()
    );
    assert!(scan(f(), f()).is_ok());
}
#[test]
fn scan_invariant_key() {
    assert!(scan(f(), key()).is_err())
}
fn timed_loop(carry: usize, constant: Type, consume: bool) -> Result<(), Error> {
    let mut b = AirBuilder::new();
    let k = b.op(Op::builtin("input", constant.clone(), 0), &[]);
    let p = b.op(Op::builtin("param", constant.clone(), 0), &[]);
    let flag = if consume {
        let mut op = Op::builtin("bernoulli", Type::boolean(), 0);
        op.control = Some(Control::Random {
            stream: "test".into(),
        });
        b.op(op, &[p])
    } else {
        b.op(Op::builtin("const", Type::boolean(), 1), &[])
    };
    let cond = b.region(std::slice::from_ref(&constant), &[flag]);
    let mut args = vec![p];
    args.truncate(carry);
    let body = b.region(std::slice::from_ref(&constant), &args);
    let mut op = Op::builtin(
        "while",
        if carry == 0 {
            Type::Tuple(vec![])
        } else {
            constant
        },
        0,
    );
    op.control = Some(Control::While { carry, maximum: 1 });
    let n = b.apply(op, &[cond, body], &[k]);
    b.validate(n)
}
#[test]
fn empty_while_carry() {
    assert!(timed_loop(0, f(), false).is_err())
}
#[test]
fn predicate_cannot_consume_key() {
    assert!(timed_loop(1, key(), true).is_err())
}
#[test]
fn predicate_token_refusal() {
    assert_eq!(
        timed_loop(1, token(), false),
        Err(Error::Unsupported("while predicate token transfer"))
    )
}
#[test]
fn while_invariant_key() {
    let mut b = AirBuilder::new();
    let ts = [f(), key()];
    let x = b.op(Op::builtin("input", f(), 0), &[]);
    let k = b.op(Op::builtin("input", key(), 1), &[]);
    let p = b.op(Op::builtin("param", f(), 0), &[]);
    let yes = b.op(Op::builtin("const", Type::boolean(), 1), &[]);
    let cond = b.region(&ts, &[yes]);
    let body = b.region(&ts, &[p]);
    let mut op = Op::builtin("while", f(), 0);
    op.control = Some(Control::While {
        carry: 1,
        maximum: 1,
    });
    let n = b.apply(op, &[cond, body], &[x, k]);
    assert!(b.validate(n).is_err());
}
#[test]
fn opaque_derivative_refused() {
    let mut b = AirBuilder::new();
    let ty = Type::Token("foreign".into());
    let t = b.op(Op::builtin("input", ty.clone(), 0), &[]);
    let n = b.op(
        Op::opaque("leaf", 1, [0; 32], [1; 32], vec![ty.clone()], ty),
        &[t],
    );
    b.bind(n, [0; 32]).unwrap();
    assert!(b.validate(n).is_err());
}

#[test]
fn state_graph_binds_floor() {
    let digest = |floor| {
        let mut b = AirBuilder::new();
        let value = Type::Scalar(Precision {
            requested: DType::F32,
            floor,
            unit: None,
        });
        let state = Type::State(Box::new(value.clone()));
        let mut first = Op::builtin("state_in", state.clone(), 0);
        first.role = Role::State("memory".into());
        let x = b.op(first, &[]);
        let reset = b.op(Op::builtin("input", value, 0), &[]);
        let mut update = Op::builtin("state_out", state, 0);
        update.role = Role::State("memory".into());
        update.control = Some(Control::State { delay: 1 });
        let root = b.op(update, &[x, reset]);
        let mut arena = Arena::default();
        let id = arena.intern(&b, root).unwrap();
        let reader = arena.read(id).unwrap();
        let Kind::Op(port) = reader.views().last().unwrap().kind else {
            panic!()
        };
        port.ty.state_spec_digest().unwrap()
    };
    assert_ne!(digest(None), digest(Some(DType::BF16)));
}
#[test]
fn derive_and_return_successor() {
    let mut b = AirBuilder::new();
    let k = b.op(Op::builtin("input", key(), 0), &[]);
    let split = b.op(
        Op::builtin("rng_split", Type::Tuple(vec![key(), key()]), 2),
        &[k],
    );
    let draw = b.op(Op::builtin("proj", key(), 0), &[split]);
    let next = b.op(Op::builtin("proj", key(), 1), &[split]);
    let mut sample = Op::builtin(
        "rng_bits",
        Type::Scalar(Precision {
            requested: DType::U32,
            floor: None,
            unit: None,
        }),
        0,
    );
    sample.control = Some(Control::Random {
        stream: "draw".into(),
    });
    let data = b.op(sample, &[draw]);
    let successor = b.op(Op::builtin("fold_in", key(), 0), &[next, data]);
    let root = b.region(&[], &[data, successor]);
    b.validate(root).unwrap();
}
#[test]
fn no_state_from_generic_parameter() {
    let mut b = AirBuilder::new();
    let state = Type::State(Box::new(f()));
    let mut arg = Op::builtin("param", state.clone(), 0);
    arg.role = Role::State("memory".into());
    let p = b.op(arg, &[]);
    let reset = b.op(Op::builtin("const", f(), 0), &[]);
    let mut next = Op::builtin("state_out", state.clone(), 0);
    next.role = Role::State("memory".into());
    next.control = Some(Control::State { delay: 1 });
    let out = b.op(next, &[p, reset]);
    let root = b.region(&[state], &[out]);
    assert!(b.validate(root).is_err());
}
#[test]
fn state_is_not_a_scan_invariant() {
    let mut b = AirBuilder::new();
    let state = Type::State(Box::new(f()));
    let mut initial = Op::builtin("state_in", state.clone(), 0);
    initial.role = Role::State("memory".into());
    let s = b.op(initial, &[]);
    let x = b.op(Op::builtin("input", f(), 0), &[]);
    let xs = b.op(Op::builtin("input", Type::f32([Dim::Lit(2)]), 1), &[]);
    let p = b.op(Op::builtin("param", f(), 0), &[]);
    let body = b.region(&[f(), f(), state], &[p]);
    let mut op = Op::builtin("scan", f(), 0);
    op.control = Some(Control::Scan {
        steps: Dim::Lit(2),
        axis: 0,
        carry: 1,
        reverse: false,
    });
    let n = b.apply(op, &[body], &[x, xs, s]);
    assert!(b.validate(n).is_err());
}
#[test]
fn pure_fault_cannot_hide_unordered_failure() {
    let mut b = AirBuilder::new();
    let n = b.op(Op::builtin("fault", f(), 0), &[]);
    assert!(b.validate(n).is_err());
}
#[test]
fn fake_key_from_legacy_tuple_marker() {
    let mut b = AirBuilder::new();
    let mut op = Op::builtin("test.marker", Type::f32([Dim::Lit(u32::MAX)]), 0);
    op.def.external_outputs = Some(1);
    op.external = true;
    let marker = b.op(op, &[]);
    let n = b.op(Op::builtin("proj", key(), 0), &[marker]);
    assert!(b.validate(n).is_err());
}
