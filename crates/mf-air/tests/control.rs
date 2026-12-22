use mf_air::*;
#[test]
fn explicit_delay_carry_and_reset() {
    let mut b = AirBuilder::new();
    let ty = Type::State(Box::new(Type::f32([Dim::Lit(4)])));
    let mut initial = Op::builtin("state_in", ty.clone(), 0);
    initial.role = Role::State("cache".into());
    let old = b.op(initial, &[]);
    let good = b.op(Op::builtin("input", Type::f32([Dim::Lit(4)]), 0), &[]);
    let bad = b.op(Op::builtin("input", Type::f32([]), 1), &[]);
    for (delay, links, valid) in [
        (1, vec![old, good], true),
        (0, vec![old, good], false),
        (1, vec![old, bad], false),
        (1, vec![good], false),
        (1, vec![good, good], false),
    ] {
        let mut next = Op::builtin("state_out", ty.clone(), 0);
        next.role = Role::State("cache".into());
        next.control = Some(Control::State { delay });
        let mut b = b.clone();
        let r = b.op(next, &links);
        if delay == 0 {
            assert_eq!(
                b.validate(r),
                Err(Error::Invalid("feedback requires positive delay"))
            )
        }
        if links.last() == Some(&bad) {
            assert_eq!(
                b.validate(r),
                Err(Error::Invalid("match the reset shape to the state"))
            )
        }
        assert_eq!(Arena::default().intern(&b, r).is_ok(), valid);
        assert!(b.encode(r).is_err());
    }
}
#[test]
fn bounded_loop_checks_carry() {
    let mut b = AirBuilder::new();
    let ty = Type::f32([]);
    let x = b.op(Op::builtin("input", ty.clone(), 0), &[]);
    let p = b.op(Op::builtin("param", ty.clone(), 0), &[]);
    let yes = b.op(Op::builtin("const", Type::boolean(), 1), &[]);
    let cond = b.region(std::slice::from_ref(&ty), &[yes]);
    let body = b.region(std::slice::from_ref(&ty), &[p]);
    for (carry, valid) in [(1, true), (0, false), (2, false)] {
        let mut op = Op::builtin("while", ty.clone(), 0);
        op.control = Some(Control::While { maximum: 0, carry });
        let mut b = b.clone();
        let r = b.apply(op, &[cond, body], &[x]);
        assert_eq!(Arena::default().intern(&b, r).is_ok(), valid);
        assert!(b.encode(r).is_err());
    }
}
#[test]
fn random_stream_requires_named_key() {
    let mut b = AirBuilder::new();
    let key = b.op(
        Op::builtin("input", Type::Key("threefry2x32".into(), 1), 0),
        &[],
    );
    for stream in ["", "sample"] {
        let mut sample = Op::builtin("bernoulli", Type::f32([]), 0);
        sample.control = Some(Control::Random {
            stream: stream.into(),
        });
        let mut b = b.clone();
        let r = b.op(sample, &[key]);
        assert_eq!(Arena::default().intern(&b, r).is_ok(), !stream.is_empty());
    }
}
#[test]
fn scan_shape_and_branch_ports() {
    let mut b = AirBuilder::new();
    let ty = Type::f32([]);
    let x = b.op(Op::builtin("input", ty.clone(), 0), &[]);
    let xs = b.op(Op::builtin("input", Type::f32([Dim::Lit(3)]), 1), &[]);
    let p = b.op(Op::builtin("param", ty.clone(), 0), &[]);
    let body = b.region(&[ty.clone(), ty.clone()], &[p]);
    for n in [3, 4] {
        let mut op = Op::builtin("scan", ty.clone(), 0);
        op.control = Some(Control::Scan {
            steps: Dim::Lit(n),
            axis: 0,
            reverse: false,
            carry: 1,
        });
        let mut b = b.clone();
        let r = b.apply(op, &[body], &[x, xs]);
        assert_eq!(Arena::default().intern(&b, r).is_ok(), n == 3);
    }
    let flag = b.op(Op::builtin("const", Type::boolean(), 1), &[]);
    let branch = b.region(std::slice::from_ref(&ty), &[p]);
    let mut op = Op::builtin("cond", ty, 0);
    op.control = Some(Control::Cond);
    let r = b.apply(op, &[branch, branch], &[flag, x]);
    assert!(Arena::default().intern(&b, r).is_ok());
}

#[test]
fn same_role_requires_invariant_state_carry() {
    let mut b = AirBuilder::new();
    let mut initial = Op::builtin(
        "state_in",
        Type::State(Box::new(Type::f32([Dim::Lit(3)]))),
        0,
    );
    initial.role = Role::State("cache".into());
    let x = b.op(initial, &[]);
    let value = Type::f32([Dim::Lit(4)]);
    let reset = b.op(Op::builtin("input", value.clone(), 0), &[]);
    let mut next = Op::builtin("state_out", Type::State(Box::new(value)), 0);
    next.role = Role::State("cache".into());
    next.control = Some(Control::State { delay: 1 });
    let n = b.op(next, &[x, reset]);
    assert_eq!(
        b.validate(n),
        Err(Error::Invalid("supply the prior state carry"))
    );
}
