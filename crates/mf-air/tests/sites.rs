use mf_air::*;
fn f() -> Type {
    Type::f32([])
}
fn tok() -> Type {
    Type::Token("log".into())
}
fn op(b: &mut AirBuilder, n: &str, t: Type, i: u32, args: &[usize]) -> usize {
    b.op(Op::builtin(n, t, i), args)
}
fn verify(g: impl Fn(bool) -> (AirBuilder, usize), expected: bool) {
    let mut a = Arena::default();
    let (b, r) = g(false);
    let id = a.intern(&b, r).unwrap();
    let (c, q) = g(true);
    c.validate(q).unwrap();
    let got = a.replace(id, &[], (&c, q));
    assert_eq!(got.is_ok(), expected)
}
fn effect(b: &mut AirBuilder, p: usize) -> usize {
    let mut e = Op::builtin("emit", tok(), 0);
    e.def.effect = "visible(log)".into();
    b.op(e, &[p])
}
#[test]
fn shared_callee_multiplicity() {
    verify(
        |alt| {
            let mut b = AirBuilder::new();
            let t = op(&mut b, "input", tok(), 0, &[]);
            let p = op(&mut b, "param", tok(), 0, &[]);
            let w = effect(&mut b, p);
            let body = b.region(&[tok()], &[w]);
            let mut x = b.apply(Op::builtin("call", tok(), 0), &[body], &[t]);
            if alt {
                x = b.apply(Op::builtin("call", tok(), 0), &[body], &[x]);
            }
            let r = b.region(&[], &[x]);
            (b, r)
        },
        true,
    )
}
#[test]
fn copy_callee_same_writes() {
    verify(
        |alt| {
            let mut b = AirBuilder::new();
            let t = op(&mut b, "input", tok(), 0, &[]);
            let body = |b: &mut AirBuilder| {
                let p = op(b, "param", tok(), 0, &[]);
                let w = effect(b, p);
                b.region(&[tok()], &[w])
            };
            let q = body(&mut b);
            let x = b.apply(Op::builtin("call", tok(), 0), &[q], &[t]);
            let q = if alt { body(&mut b) } else { q };
            let y = b.apply(Op::builtin("call", tok(), 0), &[q], &[x]);
            let r = b.region(&[], &[y]);
            (b, r)
        },
        true,
    )
}
#[test]
fn ordered_effects_control() {
    for dep in [false, true] {
        let mut b = AirBuilder::new();
        let t = op(&mut b, "input", tok(), 0, &[]);
        let d = op(&mut b, "input", f(), 1, &[]);
        let flag = op(&mut b, "const", Type::boolean(), 1, &[]);
        let p = op(&mut b, "param", f(), 0, &[]);
        let pred = b.region(&[f()], &[flag]);
        let body = b.region(&[f()], &[p]);
        let mut o = Op::builtin("while", f(), 0);
        o.control = Some(Control::While {
            maximum: 0,
            carry: 1,
        });
        let x = b.apply(o, &[pred, body], &[d]);
        let mut e = Op::builtin("emit", tok(), 0);
        e.def.effect = "visible(log)".into();
        let w = b.op(e, &[t, x][..if dep { 2 } else { 1 }]);
        let r = b.region(&[], &[x, w]);
        assert_eq!(b.validate(r).is_ok(), dep)
    }
}
#[test]
fn nested_schema_by_site() {
    verify(
        |alt| {
            let mut b = AirBuilder::new();
            let slots = [0, 1].map(|i| {
                let t = if (i == 0) ^ alt { f() } else { Type::boolean() };
                let x = op(&mut b, "const", t.clone(), 0, &[]);
                let y = op(&mut b, "const", f(), 0, &[]);
                let body = b.region(&[t], &[y]);
                let mut o = Op::builtin("call", f(), 0);
                o.role = Role::mechanism("gate", InfoFlow::Tokenwise);
                let gate = b.apply(o, &[body], &[x]);
                let inner = b.region(&[], &[gate]);
                let mut outer = Op::builtin("call", f(), 0);
                outer.words[1] = i;
                b.apply(outer, &[inner], &[])
            });
            let outs = if alt { [slots[1], slots[0]] } else { slots };
            let r = b.region(&[], &outs);
            (b, r)
        },
        false,
    )
}
#[test]
fn affine_constant_offset() {
    let n = Dim::Var("N".into());
    let a = |l, r| Dim::Add(Box::new(l), Box::new(r));
    for i in [1, 2, 3] {
        let mut b = AirBuilder::new();
        let x = op(
            &mut b,
            "input",
            Type::f32([a(a(n.clone(), Dim::Lit(1)), Dim::Lit(1))]),
            0,
            &[],
        );
        let y = op(
            &mut b,
            "neg",
            Type::f32([a(n.clone(), Dim::Lit(i))]),
            0,
            &[x],
        );
        assert_eq!(b.validate(y).is_ok(), i == 2)
    }
}
#[test]
fn zero_factor() {
    let n = BoundedDim {
        name: "N".into(),
        min: 3,
        max: 4,
    };
    let m = BoundedDim {
        name: "M".into(),
        min: 0,
        max: 0,
    };
    let mut b = AirBuilder::new();
    let x = op(&mut b, "input", Type::f32([Dim::Product(n, m)]), 0, &[]);
    let y = op(&mut b, "neg", Type::f32([Dim::Lit(0)]), 0, &[x]);
    assert!(b.validate(y).is_ok())
}
#[test]
fn marker_mismatch() {
    let mut b = AirBuilder::new();
    let mut o = Op::builtin("ex", Type::f32([Dim::Lit(u32::MAX)]), 0);
    o.external = true;
    o.def.external_outputs = Some(1);
    o.def.rule = "(f32[])->(f32[]) elementwise".into();
    let x = op(&mut b, "input", f(), 0, &[]);
    let y = b.op(o, &[x]);
    assert!(b.validate(y).is_err())
}
#[test]
fn rank_zero() {
    for i in [0, 1] {
        let mut b = AirBuilder::new();
        let mut o = Op::builtin("ex", f(), 0);
        o.external = true;
        o.def.external_outputs = Some(1);
        o.def.rule = "(f32[])->(f32[]) elementwise".into();
        let x = op(
            &mut b,
            "input",
            if i == 0 { f() } else { Type::boolean() },
            0,
            &[],
        );
        let y = b.op(o, &[x]);
        assert_eq!(b.validate(y).is_ok(), i == 0)
    }
}

fn foreign() -> Type {
    Type::Token("foreign".into())
}
fn opaque(b: &mut AirBuilder, t: usize) -> usize {
    let o = Op::opaque(
        "external.process",
        1,
        [1; 32],
        [2; 32],
        vec![foreign()],
        foreign(),
    );
    b.op(o, &[t])
}
fn check_candidate(g: impl Fn(bool) -> (AirBuilder, usize), want: bool) {
    let mut a = Arena::default();
    let (b, r) = g(false);
    let id = a.intern(&b, r).unwrap();
    let (c, q) = g(true);
    assert_eq!(c.validate(q).is_ok(), want);
    let before = a.read(id).unwrap();
    let n = a.replace(id, &[], (&c, q));
    assert_eq!(a.read(id).unwrap(), before);
    assert_eq!(n.is_ok(), want)
}
#[test]
fn opaque_into_tokenwise() {
    check_candidate(
        |inside| {
            let mut b = AirBuilder::new();
            let t = b.op(Op::builtin("param", foreign(), 0), &[]);
            let p = b.op(Op::builtin("param", foreign(), 0), &[]);
            let (arg, term) = if inside {
                (t, opaque(&mut b, p))
            } else {
                (opaque(&mut b, t), p)
            };
            let body = b.region(&[foreign()], &[term]);
            let mut o = Op::builtin("call", foreign(), 0);
            o.role = Role::mechanism("tokenwise", InfoFlow::Tokenwise);
            let c = b.apply(o, &[body], &[arg]);
            let r = b.region(&[foreign()], &[c]);
            (b, r)
        },
        false,
    )
}
#[test]
fn global_into_tokenwise() {
    check_candidate(
        |inside| {
            let mut b = AirBuilder::new();
            let x = b.op(Op::builtin("input", f(), 0), &[]);
            let p = b.op(Op::builtin("param", f(), 0), &[]);
            let q = b.op(Op::builtin("param", f(), 0), &[]);
            let gb = b.region(&[f()], &[q]);
            let mut global = Op::builtin("call", f(), 0);
            global.role = Role::mechanism("global", InfoFlow::Global);
            let y = b.apply(global, &[gb], &[if inside { p } else { x }]);
            let body = b.region(&[f()], &[if inside { y } else { p }]);
            let mut o = Op::builtin("call", f(), 0);
            o.role = Role::mechanism("tokenwise", InfoFlow::Tokenwise);
            let c = b.apply(o, &[body], &[if inside { x } else { y }]);
            let r = b.region(&[], &[c]);
            (b, r)
        },
        false,
    )
}
#[test]
fn change_while_ordinary() {
    check_candidate(
        |alt| {
            let mut b = AirBuilder::new();
            let x = b.op(Op::builtin("input", f(), 0), &[]);
            let p = b.op(Op::builtin("param", f(), 0), &[]);
            let y = b.op(Op::builtin("const", Type::boolean(), 0), &[]);
            let pred = b.region(&[f()], &[y]);
            let sub = b.region(&[f()], &[p]);
            let z = if alt {
                x
            } else {
                let mut w = Op::builtin("while", f(), 0);
                w.control = Some(Control::While {
                    maximum: 1,
                    carry: 1,
                });
                b.apply(w, &[pred, sub], &[x])
            };
            let r = b.region(&[], &[z]);
            (b, r)
        },
        true,
    )
}
#[test]
fn zero_return_false_distinct() {
    let mut b = AirBuilder::new();
    let x = b.op(Op::builtin("input", f(), 0), &[]);
    let p = b.op(Op::builtin("param", f(), 0), &[]);
    let y = b.op(Op::builtin("const", Type::boolean(), 0), &[]);
    let pred = b.region(&[f()], &[y]);
    let sub = b.region(&[f()], &[p]);
    let mut w = Op::builtin("while", f(), 0);
    w.control = Some(Control::While {
        maximum: 1,
        carry: 1,
    });
    let z = b.apply(w, &[pred, sub], &[x]);
    let mut a = Arena::default();
    let left = a.intern(&b, z).unwrap();
    let right = a.intern(&b, z).unwrap();
    assert_eq!(
        a.read(left).unwrap().class(z),
        a.read(right).unwrap().class(z)
    )
}

fn slot(b: &mut AirBuilder, name: &str, t: Type, x: usize) -> usize {
    let r = op(b, "const", f(), 1, &[]);
    let sub = b.region(&[t], &[r]);
    let mut call = Op::builtin("call", f(), 0);
    call.role = named(name);
    b.apply(call, &[sub], &[x])
}
fn check(g: impl Fn(bool) -> (AirBuilder, usize), ok: bool) {
    let mut a = Arena::default();
    let (b, r) = g(false);
    let id = a.intern(&b, r).unwrap();
    let (c, t) = g(true);
    c.validate(t).unwrap();
    let got = a.replace(id, &[], (&c, t));
    assert_eq!(got.is_ok(), ok)
}
fn data(d: Dim) -> Type {
    Type::f32([d])
}
#[test]
fn same_symbolic_slot() {
    check(
        |alt| {
            let mut b = AirBuilder::new();
            let n = Dim::Var("N".into());
            let d = if alt {
                Dim::Scale(2, Box::new(n))
            } else {
                Dim::Add(Box::new(n.clone()), Box::new(n))
            };
            let x = op(&mut b, "input", data(d.clone()), 0, &[]);
            let s = slot(&mut b, "gate", data(d), x);
            let r = b.region(&[], &[s]);
            (b, r)
        },
        true,
    )
}
#[test]
fn reorder_sum() {
    check(
        |alt| {
            let mut b = AirBuilder::new();
            let x = op(&mut b, "input", f(), 0, &[]);
            let s = slot(&mut b, "gate", f(), x);
            let t = slot(&mut b, "mixer", f(), x);
            let args = if alt { [t, s] } else { [s, t] };
            let sum = op(&mut b, "add", f(), 0, &args);
            let r = b.region(&[], &[sum]);
            (b, r)
        },
        true,
    )
}
#[test]
fn keep_slot_duplicated_data() {
    check(
        |alt| {
            let mut b = AirBuilder::new();
            let x = op(&mut b, "input", f(), 0, &[]);
            let s = slot(&mut b, "gate", f(), x);
            let y = op(&mut b, "add", f(), 0, &[s, if alt { s } else { x }]);
            let r = b.region(&[], &[y]);
            (b, r)
        },
        true,
    )
}
#[test]
fn unary_slot() {
    check(
        |alt| {
            let mut b = AirBuilder::new();
            let x = op(&mut b, "input", f(), 0, &[]);
            let s = slot(&mut b, "gate", f(), x);
            let y = if alt {
                op(&mut b, "square", f(), 0, &[s])
            } else {
                s
            };
            let r = b.region(&[], &[y]);
            (b, r)
        },
        true,
    )
}
#[test]
fn state_reset_data() {
    check(
        |alt| {
            let mut b = AirBuilder::new();
            let st = Type::State(Box::new(f()));
            let mut s = Op::builtin("state_in", st.clone(), 0);
            s.role = Role::State("x".into());
            let a = b.op(s, &[]);
            let y = op(&mut b, "const", f(), alt as u32, &[]);
            let mut o = Op::builtin("state_out", st, 0);
            o.role = Role::State("x".into());
            o.control = Some(Control::State { delay: 1 });
            let z = b.op(o, &[a, y]);
            let r = b.region(&[], &[z]);
            (b, r)
        },
        true,
    )
}

fn key() -> Type {
    Type::Key("threefry2x32".into(), 1)
}
fn ordinary(b: &mut AirBuilder, alt: bool) -> usize {
    let x = op(b, "input", f(), 7, &[]);
    op(b, if alt { "square" } else { "neg" }, f(), 0, &[x])
}
fn emission(b: &mut AirBuilder, t: usize, name: &str) -> usize {
    let mut o = Op::builtin("emit", tok(), 0);
    o.def.version = if name == "emit_a" { 1 } else { 2 };
    o.def.effect = "visible(log)".into();
    b.op(o, &[t])
}
fn writes(alt: bool, mode: u32) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let d = ordinary(&mut b, alt);
    let t = op(&mut b, "input", tok(), 1, &[]);
    let [a, c] = if alt && mode == 1 {
        ["emit_b", "emit_a"]
    } else {
        ["emit_a", "emit_b"]
    };
    let u = emission(&mut b, t, a);
    let v = emission(&mut b, u, c);
    let r = if alt && mode == 2 {
        b.region(&[], &[d])
    } else {
        b.region(&[], &[d, v])
    };
    (b, r)
}
#[test]
fn effect_order() {
    for k in [0, 2, 1] {
        verify_order(k)
    }
}
#[test]
fn opaque_order() {
    verify(
        |alt| {
            let mut b = AirBuilder::new();
            let d = ordinary(&mut b, alt);
            let t = Type::Token("foreign".into());
            let mut x = op(&mut b, "input", t.clone(), 0, &[]);
            for i in if alt { [2, 1] } else { [1, 2] } {
                let o = Op::opaque(
                    &format!("write{i}"),
                    1,
                    [i; 32],
                    [4; 32],
                    vec![t.clone()],
                    t.clone(),
                );
                x = b.op(o, &[x]);
            }
            let r = b.region(&[], &[x, d]);
            (b, r)
        },
        true,
    )
}
#[test]
fn change_branch() {
    verify(
        |alt| {
            let mut b = AirBuilder::new();
            let d = ordinary(&mut b, alt);
            let t = op(&mut b, "input", tok(), 0, &[]);
            let g = op(&mut b, "const", Type::boolean(), 1, &[]);
            let p = op(&mut b, "param", tok(), 0, &[]);
            let w = emission(&mut b, p, "emit_a");
            let yes = b.region(&[tok()], &[w]);
            let no = b.region(&[tok()], &[p]);
            let mut o = Op::builtin("cond", tok(), 0);
            o.control = Some(Control::Cond);
            let arms = if alt { [no, yes] } else { [yes, no] };
            let x = b.apply(o, &arms, &[g, t]);
            let r = b.region(&[], &[x, d]);
            (b, r)
        },
        true,
    )
}
#[test]
fn stochastic_flow() {
    check_candidate(
        |alt| {
            let mut b = AirBuilder::new();
            let d = ordinary(&mut b, alt);
            let x = op(&mut b, "input", key(), 0, &[]);
            let p = op(&mut b, "param", key(), 0, &[]);
            let z = if alt {
                let mut o = Op::builtin("rng_bits", f(), 0);
                o.control = Some(Control::Random { stream: "s".into() });
                b.op(o, &[p])
            } else {
                op(&mut b, "const", f(), 0, &[])
            };
            let sub = b.region(&[key()], &[z]);
            let mut o = Op::builtin("call", f(), 0);
            o.role = Role::mechanism("tokenwise", InfoFlow::Tokenwise);
            let v = b.apply(o, &[sub], &[x]);
            let r = b.region(&[], &[v, d]);
            (b, r)
        },
        false,
    )
}
fn verify_order(k: u32) {
    let (b, r) = writes(false, k);
    let mut arena = Arena::default();
    let old = arena.intern(&b, r).unwrap();
    let (c, q) = writes(true, k);
    assert_eq!(arena.replace(old, &[], (&c, q)).is_ok(), k != 2)
}

#[test]
fn scan_obeys_site_class() {
    for name in ["tokenwise", "causal-mix", "scan/state", "global"] {
        let make = |with_scan: bool| {
            let mut b = AirBuilder::new();
            let xs = Type::f32([Dim::Lit(2)]);
            let init = op(&mut b, "input", f(), 0, &[]);
            let data = op(&mut b, "input", xs.clone(), 1, &[]);
            let p = op(&mut b, "param", f(), 0, &[]);
            let result = if with_scan {
                let seq = op(&mut b, "param", xs.clone(), 1, &[]);
                let carry = op(&mut b, "param", f(), 0, &[]);
                let body = b.region(&[f(), f()], &[carry]);
                let mut scan = Op::builtin("scan", f(), 0);
                scan.control = Some(Control::Scan {
                    steps: Dim::Lit(2),
                    carry: 1,
                    axis: 0,
                    reverse: false,
                });
                b.apply(scan, &[body], &[p, seq])
            } else {
                p
            };
            let inner = b.region(&[f(), xs], &[result]);
            let mut call = Op::builtin("call", f(), 0);
            call.role = named(name);
            let out = b.apply(call, &[inner], &[init, data]);
            (b, out, inner)
        };
        let (b, r, _) = make(false);
        let (c, q, body) = make(true);
        assert_eq!(c.validate(q).is_ok(), name != "tokenwise");
        let mut a = Arena::default();
        let id = a.intern(&b, r).unwrap();
        for (path, at) in [(&[][..], q), (&[0][..], body)] {
            assert_eq!(
                a.replace(id, path, (&c, at)).is_ok(),
                name != "tokenwise",
                "{name} {path:?}"
            );
        }
    }
}

#[test]
fn rng_needs_its_own_channel() {
    verify(
        |draw| {
            let mut b = AirBuilder::new();
            let k = op(&mut b, "input", key(), 0, &[]);
            let p = op(&mut b, "param", key(), 0, &[]);
            let value = if draw {
                let mut random = Op::builtin("rng_bits", f(), 0);
                random.control = Some(Control::Random {
                    stream: "sample".into(),
                });
                b.op(random, &[p])
            } else {
                op(&mut b, "const", f(), 0, &[])
            };
            let r = b.region(&[key()], &[value]);
            let mut call = Op::builtin("call", f(), 0);
            call.role = Role::mechanism("stochastic", InfoFlow::Stochastic);
            let x = b.apply(call, &[r], &[k]);
            (b, x)
        },
        false,
    )
}

// The kind equals the class in these fixtures, except for other names.
fn named(text: &str) -> Role {
    use InfoFlow::*;
    let class = match text {
        "global" => Global,
        "opaque" => Opaque,
        "stochastic" => Stochastic,
        "causal-mix" => CausalMix,
        "scan/state" => ScanState,
        _ => Tokenwise,
    };
    Role::mechanism(text, class)
}
