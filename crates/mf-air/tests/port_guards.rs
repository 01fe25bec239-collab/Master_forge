use mf_air::*;
fn scalar() -> Type {
    Type::f32([])
}
fn v() -> Type {
    Type::f32([Dim::Lit(1)])
}
fn historical(which: u8) -> Result<(), Error> {
    let mut b = AirBuilder::new();
    let mut o = Op::builtin(
        if which == 1 {
            "test.other"
        } else {
            "test.payload_observer"
        },
        v(),
        0,
    );
    o.external = true;
    let d = &mut o.def;
    d.external_outputs = Some(1);
    d.rule = "declared signature".into();
    d.respects_nan = false;
    d.numerics = Numerics::Opaque;
    let mut bytes = 4u64.to_le_bytes().to_vec();
    bytes.extend((if which == 2 { 18u32 } else { 17 }).to_le_bytes());
    d.reference = blake3::derive_key("w1 worker artifact", &bytes);
    let x = b.op(
        Op::builtin("input", if which == 3 { scalar() } else { v() }, 0),
        &[],
    );
    let y = b.op(o, &[x]);
    b.validate(y)
}
#[test]
fn known_binding() {
    historical(0).unwrap();
    assert!(historical(1).is_err())
}
#[test]
fn known_reference() {
    historical(0).unwrap();
    assert!(historical(2).is_err())
}
#[test]
fn known_word() {
    historical(0).unwrap();
    assert!(historical(3).is_err())
}
#[test]
fn distinct_instances() {
    let g = |i| {
        let mut b = AirBuilder::new();
        let x = b.op(Op::builtin("const", scalar(), 0), &[]);
        let r = b.region(&[], &[x]);
        let mut o = Op::builtin("call", scalar(), 0);
        o.role = Role::mechanism("gate", InfoFlow::Tokenwise);
        o.words[1] = i;
        let y = b.apply(o, &[r], &[]);
        let root = b.region(&[], &[y]);
        (b, root)
    };
    let mut a = Arena::default();
    let (b, r) = g(1);
    let id = a.intern(&b, r).unwrap();
    let (c, q) = g(2);
    c.validate(q).unwrap();
    assert!(a.replace(id, &[], (&c, q)).is_err())
}
fn loop_fixture() -> (AirBuilder, usize, usize) {
    let mut b = AirBuilder::new();
    let x = b.op(Op::builtin("input", scalar(), 0), &[]);
    let p = b.op(Op::builtin("param", scalar(), 0), &[]);
    let y = b.op(Op::builtin("const", Type::boolean(), 1), &[]);
    let pred = b.region(&[scalar()], &[y]);
    let sub = b.region(&[scalar()], &[p]);
    let mut w = Op::builtin("while", scalar(), 0);
    w.control = Some(Control::While {
        maximum: 1,
        carry: 1,
    });
    let z = b.apply(w, &[pred, sub], &[x]);
    (b, x, z)
}
#[test]
fn lost_fault() {
    let (b, x, z) = loop_fixture();
    b.validate(z).unwrap();
    assert!(b.validate(x).is_err())
}
#[test]
fn distinct_fault() {
    let (b, _, z) = loop_fixture();
    let mut a = Arena::default();
    let left = a.intern(&b, z).unwrap();
    let right = a.intern(&b, z).unwrap();
    assert_ne!(
        a.read(left).unwrap().class(z),
        a.read(right).unwrap().class(z)
    )
}
fn should_refuse(g: impl Fn(bool) -> (AirBuilder, usize)) {
    let mut a = Arena::default();
    let (b, r) = g(false);
    let id = a.intern(&b, r).unwrap();
    let (c, q) = g(true);
    c.validate(q).unwrap();
    assert!(a.replace(id, &[], (&c, q)).is_err())
}
fn token() -> Type {
    Type::Token("log".into())
}
fn sequence(b: &mut AirBuilder, t: usize, fault: bool) -> usize {
    let mut o = Op::builtin(if fault { "fault" } else { "emit" }, token(), 0);
    o.def.effect = if fault { "may-fail" } else { "visible(log)" }.into();
    b.op(o, &[t])
}
#[test]
fn added_effect() {
    should_refuse(|alt| {
        let mut b = AirBuilder::new();
        let t = b.op(Op::builtin("input", token(), 0), &[]);
        let y = if alt { sequence(&mut b, t, false) } else { t };
        let r = b.region(&[], &[y]);
        (b, r)
    })
}
#[test]
fn different_effect() {
    should_refuse(|alt| {
        let mut b = AirBuilder::new();
        let t = b.op(Op::builtin("input", token(), 0), &[]);
        let y = sequence(&mut b, t, alt);
        let r = b.region(&[], &[y]);
        (b, r)
    })
}
#[test]
fn source_number() {
    should_refuse(|alt| {
        let mut b = AirBuilder::new();
        let t = b.op(Op::builtin("input", token(), alt as u32), &[]);
        let r = b.region(&[], &[t]);
        (b, r)
    })
}
#[test]
fn tagged_slot() {
    should_refuse(|alt| {
        let mut b = AirBuilder::new();
        let p = b.op(Op::builtin("const", scalar(), 0), &[]);
        let body = b.region(&[], &[p]);
        let mut o = Op::builtin("call", scalar(), 0);
        o.role = named(if alt { "global" } else { "tokenwise" });
        let c = b.apply(o, &[body], &[]);
        let r = b.region(&[], &[c]);
        (b, r)
    })
}
#[test]
fn nullary_width() {
    let mut b = AirBuilder::new();
    let mut o = Op::builtin("ex", Type::f32([Dim::Lit(2)]), 0);
    o.external = true;
    o.def.external_outputs = Some(1);
    o.def.rule = "()->(f32) elementwise".into();
    let y = b.op(o, &[]);
    assert!(b.validate(y).is_err())
}
#[test]
fn logical_identities() {
    let n = Dim::Var("N".into()).modulo(3).unwrap();
    for x in [
        Dim::Scale(1, Box::new(n.clone())),
        n.clone().floor_div(1).unwrap(),
        Dim::Add(Box::new(n.clone()), Box::new(Dim::Lit(0))),
    ] {
        let mut b = AirBuilder::new();
        let p = b.op(Op::builtin("input", Type::f32([n.clone()]), 0), &[]);
        let z = b.op(Op::builtin("neg", Type::f32([x]), 0), &[p]);
        b.validate(z).unwrap()
    }
}
#[test]
fn zero_width() {
    let mut b = AirBuilder::new();
    let mut o = Op::builtin("nil", Type::Tuple(vec![]), 0);
    o.external = true;
    o.def.external_outputs = Some(0);
    o.def.rule = "()->() elementwise".into();
    let y = b.op(o, &[]);
    assert!(b.validate(y).is_err())
}
#[test]
fn actual_result_count() {
    let mut b = AirBuilder::new();
    let mut o = Op::builtin("two", v(), 0);
    o.external = true;
    o.def.external_outputs = Some(2);
    o.def.rule = "()->(f32,f32) elementwise".into();
    let y = b.op(o, &[]);
    assert!(b.validate(y).is_err())
}
#[test]
fn lost_while_in_slot() {
    should_refuse(|alt| {
        let mut b = AirBuilder::new();
        let yes = b.op(Op::builtin("const", Type::boolean(), 1), &[]);
        let p = b.op(Op::builtin("param", Type::boolean(), 0), &[]);
        let pred = b.region(&[Type::boolean()], &[yes]);
        let body = b.region(&[Type::boolean()], &[p]);
        let mut o = Op::builtin(if alt { "cond" } else { "while" }, Type::boolean(), 0);
        o.role = Role::mechanism("gate", InfoFlow::Tokenwise);
        o.control = Some(if alt {
            Control::Cond
        } else {
            Control::While {
                maximum: 1,
                carry: 1,
            }
        });
        let y = b.apply(o, &[pred, body], &[yes, yes][..if alt { 2 } else { 1 }]);
        let r = b.region(&[], &[y]);
        (b, r)
    })
}
#[test]
fn different_parameter_type() {
    should_refuse(|alt| {
        let mut b = AirBuilder::new();
        let mut o = Op::builtin("weight", if alt { Type::boolean() } else { scalar() }, 0);
        o.role = Role::Parameter {
            slot: 0,
            instance: 0,
        };
        let a = b.op(o, &[]);
        let z = b.op(Op::builtin("const", scalar(), 0), &[]);
        let y = if alt {
            b.op(Op::builtin("where", scalar(), 0), &[a, z, z])
        } else {
            b.op(Op::builtin("add", scalar(), 0), &[a, z])
        };
        let r = b.region(&[], &[y]);
        (b, r)
    })
}

#[test]
fn named_port_role() {
    should_refuse(|alt| {
        let mut b = AirBuilder::new();
        let mut op = Op::builtin("const", scalar(), 0);
        op.role = if alt { Role::Metric } else { Role::Objective };
        let value = b.op(op, &[]);
        let r = b.region(&[], &[value]);
        (b, r)
    })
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
