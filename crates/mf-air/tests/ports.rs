use mf_air::*;
use mf_types::ObjectType;
fn f(n: u32) -> Type {
    Type::f32([Dim::Lit(n)])
}
fn marker() -> Type {
    f(u32::MAX)
}
fn constant(b: &mut AirBuilder, t: Type) -> usize {
    b.op(Op::builtin("const", t, 0), &[])
}
fn open(bytes: &[u8], def: Definition) -> Result<AirBuilder, Error> {
    decode(
        bytes,
        ObjectType::AIR_SEGMENT.id_of(bytes),
        &[registry::Entry::record(def)?],
        Limits {
            nodes: 16,
            depth: 16,
            items: 128,
            bytes: 4096,
        },
    )
}
#[test]
fn bitcast_requires_one_matching_operand() {
    for (n, ty) in [(0, f(1)), (2, f(1)), (1, f(3))] {
        let mut b = AirBuilder::new();
        let x = constant(&mut b, f(1));
        let y = b.op(Op::builtin("bitcast", ty, 0), &vec![x; n]);
        assert!(b.ordered(y).is_err());
        assert!(b.encode_segment(y).is_err());
        assert!(Arena::default().intern(&b, y).is_err());
    }
}
#[test]
fn decoder_checks_signature_even_with_matching_digests() {
    let mut b = AirBuilder::new();
    let n = constant(&mut b, f(1));
    let mut bytes = b.encode_segment(n).unwrap();
    let mut record = b.encode(n).unwrap().pop().unwrap();
    for name in ["bitcast", "neg", "div"] {
        let def = Op::builtin(name, f(1), 0).def;
        bytes[44..76].copy_from_slice(def.meaning().as_bytes());
        record.bytes[..32].copy_from_slice(def.meaning().as_bytes());
        bytes[7..39].copy_from_slice(record.digest().as_bytes());
        assert!(open(&bytes, def).is_err());
    }
}
fn external(n: usize, ty: Type) -> Op {
    let mut op = Op::builtin("example.external", ty, 0);
    op.external = true;
    op.def.external_outputs = Some(n);
    op
}
#[test]
fn changed_arity_cannot_load() {
    let mut b = AirBuilder::new();
    let mut op = external(1, f(1));
    op.def.rule = "()->(f32) elementwise".into();
    let x = b.op(op.clone(), &[]);
    let bytes = b.encode_segment(x).unwrap();
    open(&bytes, op.def.clone()).unwrap();
    for n in [2, 3, usize::MAX] {
        op.def.external_outputs = Some(n);
        assert!(open(&bytes, op.def.clone()).is_err());
        let y = b.op(op.clone(), &[]);
        assert!(b.ordered(y).is_err());
    }
}
#[test]
fn ambiguous_tuple_width_refused() {
    for n in [1, 2, 4] {
        let mut b = AirBuilder::new();
        let n = b.op(external(n, marker()), &[]);
        assert!(b.encode_segment(n).is_err());
    }
}
#[test]
fn external_arity_rebinding() {
    let a = external(1, f(1)).def;
    let b = external(2, f(1)).def;
    assert_eq!(a.check_registration(&b), Err(Error::Binding));
}
#[test]
fn zero_external_outputs() {
    let mut b = AirBuilder::new();
    let n = b.op(external(0, Type::Tuple(vec![])), &[]);
    assert!(b.validate(n).is_err());
}
#[test]
fn neg_cannot_claim_external() {
    let mut b = AirBuilder::new();
    let x = constant(&mut b, f(1));
    let mut op = external(1, f(1));
    op.def.rule = "(f32)->(f32) elementwise".into();
    op.def.name = "neg".into();
    let n = b.op(op, &[x]);
    assert!(b.validate(n).is_err());
}
fn commute(pair: (u8, u8)) {
    let mut b = AirBuilder::new();
    let x = constant(&mut b, f(1));
    let mut op = Op::builtin("add", f(1), 0);
    op.def.commutative_operands = vec![pair];
    let n = b.op(op, &[x, x]);
    assert!(b.validate(n).is_err());
}
#[test]
fn commute_range() {
    commute((0, 9))
}
#[test]
fn commute_distinct() {
    commute((0, 0))
}
#[test]
fn fold_in_accepts_native_u32_only() {
    for dtype in [DType::F32, DType::I32, DType::U64, DType::Bool, DType::U32] {
        let mut b = AirBuilder::new();
        let key = Type::Key("threefry2x32".into(), 1);
        let x = b.op(Op::builtin("input", key.clone(), 0), &[]);
        let ty = Type::Scalar(Precision {
            requested: dtype,
            floor: None,
            unit: None,
        });
        let d = b.op(Op::builtin("const", ty, 0x7fc00001), &[]);
        let n = b.op(Op::builtin("fold_in", key, 0), &[x, d]);
        assert_eq!(b.validate(n).is_ok(), dtype == DType::U32);
    }
}
#[test]
fn legacy_scan_checks_sequence_and_formals() {
    for (formal, xs) in [
        (f(99), Some(f(2))),
        (f(1), None),
        (f(1), Some(Type::f32([]))),
    ] {
        let mut b = AirBuilder::new();
        let x = constant(&mut b, f(1));
        let mut params = vec![formal];
        let mut args = vec![x];
        if let Some(t) = xs {
            params.push(f(1));
            args.push(constant(&mut b, t))
        }
        let body = b.region(&params, &[x]);
        let root = b.apply(Op::builtin("scan", marker(), 0), &[body], &args);
        assert!(b.ordered(root).is_err())
    }
}
#[test]
fn legacy_while_requires_carry_and_scalar_decision() {
    for (count, width) in [(0, 1), (1, 17), (1, 2)] {
        let mut b = AirBuilder::new();
        let decision = constant(&mut b, f(width));
        let x = constant(&mut b, f(1));
        let args = vec![x; count];
        let params = vec![f(1); count];
        let cond = b.region(&params, &[decision]);
        let body = b.region(&params, &args);
        let n = b.apply(Op::builtin("while", marker(), 0), &[cond, body], &args);
        assert!(b.ordered(n).is_err());
    }
}
fn constrained(n: u32) -> Type {
    let x = BoundedDim {
        name: "N".into(),
        min: n,
        max: n,
    };
    Type::f32([Dim::Product(x.clone(), x)])
}
#[test]
fn one_domain_across_ports() {
    for tuple in [true, false] {
        let mut b = AirBuilder::new();
        let ts = vec![constrained(1), constrained(2)];
        let n = if tuple {
            b.op(Op::builtin("input", Type::Tuple(ts), 0), &[])
        } else {
            let a = constant(&mut b, ts[0].clone());
            let c = constant(&mut b, ts[1].clone());
            b.region(&[], &[a, c])
        };
        assert!(b.validate(n).is_err());
    }
}
fn equivalent() -> Type {
    Type::f32([Dim::Lit(3).floor_div(2).unwrap()])
}
#[test]
fn equivalent_call_tuple_and_edit() {
    let mut b = AirBuilder::new();
    let x = constant(&mut b, equivalent());
    let p = b.op(Op::builtin("param", equivalent(), 0), &[]);
    let child = b.region(&[f(1)], &[p]);
    let y = b.apply(Op::builtin("call", f(1), 0), &[child], &[x]);
    let z = b.op(
        Op::builtin("tuple", Type::Tuple(vec![equivalent()]), 0),
        &[y],
    );
    let root = b.op(Op::builtin("proj", f(1), 0), &[z]);
    let mut arena = Arena::default();
    let id = arena.intern(&b, root).unwrap();
    let v = constant(&mut b, f(1));
    arena.replace(id, &[0, 0, 1], (&b, v)).unwrap();
}
#[test]
fn lookup_skips_unencodable_roots() {
    let mut b = AirBuilder::new();
    let mut a = Arena::default();
    for t in [Type::boolean(), equivalent()] {
        let n = constant(&mut b, t);
        a.intern(&b, n).unwrap();
    }
    let x = constant(&mut b, f(1));
    let digest = b.ordered(x).unwrap();
    assert_eq!(a.root(digest), Ok(None));
    let id = a.intern(&b, x).unwrap();
    assert_eq!(a.root(digest), Ok(Some(id)));
}

#[test]
fn equivalent_state_reset_and_carry() {
    let mut b = AirBuilder::new();
    let mut initial = Op::builtin("state_in", Type::State(Box::new(equivalent())), 0);
    initial.role = Role::State("buffer".into());
    let x = b.op(initial, &[]);
    let reset = constant(&mut b, equivalent());
    let mut update = Op::builtin("state_out", Type::State(Box::new(f(1))), 0);
    update.role = Role::State("buffer".into());
    update.control = Some(Control::State { delay: 1 });
    let n = b.op(update, &[x, reset]);
    b.validate(n).unwrap();
}
#[test]
fn equivalent_loop_and_sequence_ports() {
    let mut b = AirBuilder::new();
    let x = constant(&mut b, equivalent());
    let p = b.op(Op::builtin("param", f(1), 0), &[]);
    let flag = constant(&mut b, Type::boolean());
    let cond = b.region(&[equivalent()], &[flag]);
    let body = b.region(&[f(1)], &[p]);
    let mut w = Op::builtin("while", equivalent(), 0);
    w.control = Some(Control::While {
        maximum: 2,
        carry: 1,
    });
    let n = b.apply(w, &[cond, body], &[x]);
    b.validate(n).unwrap();
    let seq = constant(&mut b, Type::f32([Dim::Lit(2), Dim::Lit(1)]));
    let body = b.region(&[f(1), equivalent()], &[p]);
    let mut scan = Op::builtin("scan", equivalent(), 0);
    scan.control = Some(Control::Scan {
        steps: Dim::Lit(5).floor_div(2).unwrap(),
        axis: 0,
        reverse: false,
        carry: 1,
    });
    let n = b.apply(scan, &[body], &[x, seq]);
    b.validate(n).unwrap();
}
#[test]
fn marked_outputs_bound_by_rule() {
    let mut b = AirBuilder::new();
    let mut op = external(2, marker());
    op.def.rule = "(f32)->(f32,f32) elementwise".into();
    let arg = constant(&mut b, f(1));
    let n = b.op(op.clone(), &[arg]);
    b.ordered(n).unwrap();
    op.def.external_outputs = Some(3);
    let bad = b.op(op, &[arg]);
    assert!(b.ordered(bad).is_err());
}
#[test]
fn legacy_marker_is_never_a_scalar_operand() {
    let mut b = AirBuilder::new();
    let a = constant(&mut b, f(1));
    let pair = b.op(Op::builtin("tuple", marker(), 0), &[a, a]);
    let bad = b.op(Op::builtin("neg", marker(), 0), &[pair]);
    assert!(b.validate(bad).is_err());
}

/// The sealed aggregates which the reference worker reads as fixed files.
#[test]
fn worker_aggregates_are_current() {
    let input = |b: &mut AirBuilder, dims, word| b.op(Op::builtin("input", f(dims), word), &[]);
    let param = |b: &mut AirBuilder, word| b.op(Op::builtin("param", f(1), word), &[]);
    let mut tuple = AirBuilder::new();
    let (x, y) = (input(&mut tuple, 1, 0), input(&mut tuple, 1, 1));
    let pair = tuple.op(Op::builtin("tuple", marker(), 0), &[x, y]);
    let first = tuple.op(Op::builtin("proj", f(1), 0), &[pair]);
    let second = tuple.op(Op::builtin("proj", f(1), 1), &[pair]);
    let tuple_root = tuple.op(Op::builtin("sub", f(1), 0), &[first, second]);

    let mut scan = AirBuilder::new();
    let (x, xs) = (input(&mut scan, 1, 0), input(&mut scan, 3, 1));
    let (carry, item) = (param(&mut scan, 0), param(&mut scan, 1));
    let sum = scan.op(Op::builtin("add", f(1), 0), &[carry, item]);
    let body = scan.region(&[f(1), f(1)], &[sum]);
    let run = scan.apply(Op::builtin("scan", marker(), 0), &[body], &[x, xs]);
    let scan_root = scan.op(Op::builtin("proj", f(1), 0), &[run]);

    let mut repeat = AirBuilder::new();
    let x = input(&mut repeat, 1, 0);
    let p = param(&mut repeat, 0);
    let flag = repeat.op(Op::builtin("lt", f(1), 0), &[p, p]);
    let test = repeat.region(&[f(1)], &[flag]);
    let body = repeat.region(&[f(1)], &[p]);
    let run = repeat.apply(Op::builtin("while", marker(), 0), &[test, body], &[x]);
    let while_root = repeat.op(Op::builtin("proj", f(1), 0), &[run]);

    let files = concat!(env!("CARGO_MANIFEST_DIR"), "/../../workers/reference/tests");
    for (name, b, root) in [
        ("tuple", tuple, tuple_root),
        ("scan", scan, scan_root),
        ("while", repeat, while_root),
    ] {
        b.validate(root).unwrap();
        let bytes = b.encode_segment(root).unwrap();
        assert_eq!(std::fs::read(format!("{files}/{name}.air")).unwrap(), bytes);
    }
}
