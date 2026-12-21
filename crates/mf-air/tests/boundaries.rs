use mf_air::*;
#[test]
fn high_word() {
    for t in [Type::boolean(), Type::f32([])] {
        let mut b = AirBuilder::new();
        let mut o = Op::builtin("const", t, 0);
        o.words[1] = 42;
        let x = b.op(o, &[]);
        let got = b.validate(x);
        assert!(got.is_err())
    }
}
#[test]
fn explicit_width() {
    for i in [1, 2] {
        let mut b = AirBuilder::new();
        let mut o = Op::builtin("example.rule", Type::f32([Dim::Lit(1)]), 0);
        o.external = true;
        o.def.external_outputs = Some(1);
        o.def.rule = "(f32)->(f32) elementwise".into();
        let x = b.op(Op::builtin("input", Type::f32([Dim::Lit(i)]), 0), &[]);
        let y = b.op(o, &[x]);
        let got = b.validate(y);
        assert_eq!(got.is_ok(), i == 1)
    }
}
#[test]
fn explicit_count() {
    let mut b = AirBuilder::new();
    let mut o = Op::builtin("example.rule", Type::f32([Dim::Lit(1)]), 0);
    o.external = true;
    o.def.external_outputs = Some(1);
    o.def.rule = "(f32)->(f32) elementwise".into();
    let y = b.op(o, &[]);
    let got = b.validate(y);
    assert!(got.is_err())
}
#[test]
fn out_of_arity() {
    let mut b = AirBuilder::new();
    let f = |n| Type::f32([Dim::Lit(n)]);
    let x = b.op(Op::builtin("input", f(1), 0), &[]);
    let mut o = Op::builtin("example.rule", f(u32::MAX), 0);
    o.external = true;
    o.def.external_outputs = Some(1);
    o.def.rule = "(f32)->(f32) elementwise".into();
    let y = b.op(o, &[x]);
    for i in [0, 1] {
        let z = b.op(Op::builtin("proj", f(1), i), &[y]);
        let got = b.ordered(z);
        assert_eq!(got.is_ok(), i == 0)
    }
}
fn f() -> Type {
    Type::f32([])
}
fn v(n: u32) -> Type {
    Type::f32([Dim::Lit(n)])
}
fn key() -> Type {
    Type::Key("threefry2x32".into(), 1)
}
fn op(b: &mut AirBuilder, name: &str, t: Type, id: u32, xs: &[usize]) -> usize {
    b.op(Op::builtin(name, t, id), xs)
}
#[test]
fn key_loop_body() {
    for bad in [false, true] {
        for kind in ["while", "scan"] {
            let mut b = AirBuilder::new();
            let [x, y] = [0, 1].map(|i| op(&mut b, "input", key(), i, &[]));
            let [p, q] = [0, 1].map(|i| op(&mut b, "param", key(), i, &[]));
            let flag = op(&mut b, "const", Type::boolean(), 1, &[]);
            let branches = [[1, if bad { 1 } else { 0 }], [0, 1]].map(|ids| {
                let ys = ids.map(|i| op(&mut b, "param", key(), i, &[]));
                b.region(&[key(), key()], &ys)
            });
            let pair = Type::Tuple(vec![key(), key()]);
            let mut choose = Op::builtin("cond", pair.clone(), 0);
            choose.control = Some(Control::Cond);
            let c = b.apply(choose, &branches, &[flag, p, q]);
            let outs = [0, 1].map(|i| op(&mut b, "proj", key(), i, &[c]));
            let mut o = Op::builtin(kind, pair, 0);
            let z = if kind == "scan" {
                let body = b.region(&[key(), key(), f()], &outs);
                let seq = op(&mut b, "input", v(3), 3, &[]);
                o.control = Some(Control::Scan {
                    steps: Dim::Lit(3),
                    axis: 0,
                    reverse: false,
                    carry: 2,
                });
                b.apply(o, &[body], &[x, y, seq])
            } else {
                let body = b.region(&[key(), key()], &outs);
                let cond = b.region(&[key(), key()], &[flag]);
                o.control = Some(Control::While {
                    maximum: 2,
                    carry: 2,
                });
                b.apply(o, &[cond, body], &[x, y])
            };
            let got = b.validate(z);
            assert_eq!(got.is_ok(), !bad)
        }
    }
}

#[test]
fn projected_literal() {
    let mut b = AirBuilder::new();
    let flag = op(&mut b, "const", Type::boolean(), 1, &[]);
    for literal in [false, true] {
        let tuple = Type::Tuple(vec![Type::boolean()]);
        let pack = if literal {
            op(&mut b, "const", tuple, 9, &[])
        } else {
            op(&mut b, "tuple", tuple, 0, &[flag])
        };
        let c = op(&mut b, "proj", Type::boolean(), 0, &[pack]);
        let x = op(&mut b, "input", f(), 1, &[]);
        let y = op(&mut b, "where", f(), 0, &[c, x, x]);
        assert_eq!(Arena::default().intern(&b, y).is_ok(), !literal)
    }
}
#[test]
fn unsupported_rule_cannot_be_written() {
    for rule in [
        "ports (f32,f32) => (f32,f32)",
        "inputs=2 outputs=2",
        "(f32) → (f32)",
        "declared signature",
        "structural compare",
    ] {
        let mut b = AirBuilder::new();
        let mut o = Op::builtin("example.rule", v(1), 0);
        o.external = true;
        o.def.external_outputs = Some(1);
        o.def.rule = rule.into();
        let y = b.op(o, &[]);
        assert_eq!(b.ordered(y), Err(Error::Binding));
        assert!(b.encode_segment(y).is_err())
    }
}
#[test]
fn loop_fault_needs_order() {
    for nested in [false, true] {
        for (ordered, flag) in [(false, 0), (false, 1), (true, 1)] {
            let mut b = AirBuilder::new();
            let data = op(&mut b, "input", f(), 0, &[]);
            let token = Type::Token("log".into());
            let t = op(&mut b, "input", token.clone(), 1, &[]);
            let p = op(&mut b, "param", f(), 0, &[]);
            let always = op(&mut b, "const", Type::boolean(), flag, &[]);
            let guard = b.region(&[f()], &[always]);
            let body = b.region(&[f()], &[p]);
            let mut w = Op::builtin("while", f(), 0);
            w.control = Some(Control::While {
                maximum: 1,
                carry: 1,
            });
            let run = b.apply(w, &[guard, body], &[if nested { p } else { data }]);
            let out = if nested {
                let region = b.region(&[f()], &[run]);
                b.apply(Op::builtin("call", f(), 0), &[region], &[data])
            } else {
                run
            };
            let mut o = Op::builtin("emit", token, 0);
            o.def.effect = "visible(log)".into();
            let args = [t, out];
            let visible = b.op(o, &args[..if ordered { 2 } else { 1 }]);
            let root = b.region(&[], &[visible, out]);
            assert_eq!(b.validate(root).is_ok(), ordered || flag == 0)
        }
    }
}
fn mechanism(ty: Type, ops: &[&str]) -> (AirBuilder, usize, usize) {
    let mut b = AirBuilder::new();
    let x = op(&mut b, "input", ty.clone(), 1, &[]);
    let mut y = if ops.is_empty() {
        op(&mut b, "const", f(), 0, &[])
    } else {
        op(&mut b, "param", ty.clone(), 0, &[])
    };
    for name in ops {
        y = op(&mut b, name, f(), 0, &[y])
    }
    let body = b.region(&[ty], &[y]);
    let mut o = Op::builtin("call", f(), 0);
    o.role = Role::mechanism("gate", InfoFlow::Tokenwise);
    let call = b.apply(o, &[body], &[x]);
    let r = b.region(&[], &[call]);
    (b, r, body)
}
#[test]
fn nested_port() {
    let (b, r, _) = mechanism(f(), &[]);
    let (c, q, _) = mechanism(Type::boolean(), &[]);
    let mut a = Arena::default();
    let root = a.intern(&b, r).unwrap();
    c.validate(q).unwrap();
    assert!(a.replace(root, &[], (&c, q)).is_err())
}
#[test]
fn primitive_and_body_substitutions() {
    let (b, r, _) = mechanism(f(), &["neg"]);
    let mut a = Arena::default();
    let root = a.intern(&b, r).unwrap();
    let old = a.read(root).unwrap();
    for names in [&["square"][..], &["neg", "square"]] {
        let (c, q, body) = mechanism(f(), names);
        let expected = a.intern(&c, q).unwrap();
        for (path, at) in [(&[][..], q), (&[0, 0], body), (&[0, 0, 0], body - 1)] {
            let n = a.replace(root, path, (&c, at)).unwrap();
            assert_eq!(a.read(n), a.read(expected));
            assert_ne!(a.read(n).unwrap(), old);
            assert_eq!(a.read(root).unwrap(), old)
        }
    }
}
#[test]
fn guard_value() {
    let build = |flag| {
        let mut b = AirBuilder::new();
        let c = op(&mut b, "const", Type::boolean(), flag, &[]);
        let [x, y] = [0, 1].map(|i| op(&mut b, "input", f(), i, &[]));
        let branches = [0, 1].map(|i| {
            let p = op(&mut b, "param", f(), i, &[]);
            b.region(&[f(), f()], &[p])
        });
        let mut select = Op::builtin("cond", f(), 0);
        select.control = Some(Control::Cond);
        let n = b.apply(select, &branches, &[c, x, y]);
        (b, n)
    };
    let (b, r) = build(0);
    let (c, q) = build(1);
    let mut a = Arena::default();
    let id = a.intern(&b, r).unwrap();
    let next = a.replace(id, &[], (&c, q)).unwrap();
    assert_ne!(a.read(id), a.read(next));
}
#[test]
fn affine_forms() {
    let n = Dim::Var("N".into());
    let m = BoundedDim {
        name: "M".into(),
        min: 1,
        max: 1,
    };
    let factor = BoundedDim {
        name: "N".into(),
        min: 1,
        max: 3,
    };
    for (source, target, ok) in [
        (n.clone().modulo(1).unwrap(), Dim::Lit(0), true),
        (
            Dim::Add(Box::new(n.clone()), Box::new(n.clone())),
            Dim::Scale(2, Box::new(n.clone())),
            true,
        ),
        (Dim::Product(factor.clone(), m.clone()), n.clone(), true),
        (Dim::Product(m, factor), n.clone(), true),
        (Dim::Scale(2, Box::new(n.clone())), n, false),
    ] {
        let mut b = AirBuilder::new();
        let x = op(&mut b, "input", Type::f32([source]), 0, &[]);
        let y = op(&mut b, "neg", Type::f32([target]), 0, &[x]);
        assert_eq!(b.validate(y).is_ok(), ok)
    }
}
#[test]
fn resolved_opaque_input_preserves_abi() {
    for expected in [3, 4] {
        for symbolic in [false, true] {
            let mut b = AirBuilder::new();
            let foreign = Type::Token("foreign".into());
            let t = op(&mut b, "input", foreign.clone(), 0, &[]);
            let var = Type::f32([Dim::Var("N".into())]);
            let x = op(
                &mut b,
                "input",
                if symbolic { v(expected) } else { var.clone() },
                1,
                &[],
            );
            let o = Op::opaque(
                "example.foreign",
                1,
                [1; 32],
                [2; 32],
                vec![foreign.clone(), if symbolic { var } else { v(expected) }],
                foreign,
            );
            let y = b.op(o.clone(), &[t, x]);
            let dim = BoundedDim {
                name: "N".into(),
                min: 4,
                max: 4,
            };
            let pin = op(
                &mut b,
                "input",
                Type::f32([Dim::Product(dim.clone(), dim)]),
                2,
                &[],
            );
            let root = b.region(&[], &[y, pin]);
            assert_eq!(b.validate(root).is_ok(), expected == 4);
            assert_eq!(b.rows()[y].kind, Kind::Op(Box::new(o)))
        }
    }
}

#[test]
fn state_contract_composes_across_whole_edits() {
    let build = |delay, reset| {
        let mut b = AirBuilder::new();
        let ty = Type::State(Box::new(f()));
        let mut first = Op::builtin("state_in", ty.clone(), 0);
        first.role = Role::State("memory".into());
        let x = b.op(first, &[]);
        let value = op(&mut b, "const", f(), reset, &[]);
        let mut last = Op::builtin("state_out", ty, 0);
        last.role = Role::State("memory".into());
        last.control = Some(Control::State { delay });
        let y = b.op(last, &[x, value]);
        let r = b.region(&[], &[y]);
        (b, r)
    };
    let (b, r) = build(1, 0);
    let mut a = Arena::default();
    let id = a.intern(&b, r).unwrap();
    let old = a.read(id).unwrap();
    for delay in [1, 2] {
        let (c, q) = build(delay, 1);
        c.validate(q).unwrap();
        assert_eq!(a.replace(id, &[], (&c, q)).is_ok(), delay == 1);
        assert_eq!(old, a.read(id).unwrap());
    }
}
#[test]
fn effect_boundary_survives_ordinary_rewrite() {
    let build = |name: &str, write: bool| {
        let mut b = AirBuilder::new();
        let token = Type::Token("log".into());
        let t = op(&mut b, "input", token.clone(), 0, &[]);
        let x = op(&mut b, "input", f(), 1, &[]);
        let y = op(&mut b, name, f(), 0, &[x]);
        let mut o = Op::builtin("emit", token, 0);
        o.def.effect = "visible(log)".into();
        let terminal = if write { b.op(o, &[t, y]) } else { t };
        let r = b.region(&[], &[terminal, y]);
        (b, r)
    };
    let (b, r) = build("neg", true);
    let mut a = Arena::default();
    let id = a.intern(&b, r).unwrap();
    for write in [false, true] {
        let (c, q) = build("square", write);
        c.validate(q).unwrap();
        let next = a.replace(id, &[], (&c, q)).unwrap();
        assert_ne!(a.read(id), a.read(next));
    }
}
