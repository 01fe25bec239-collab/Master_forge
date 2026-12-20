//! Scoped replacement through the public builder and arena.
use mf_air::*;

fn replace(
    a: &AirBuilder,
    x: usize,
    path: &[usize],
    b: &AirBuilder,
    y: usize,
) -> Result<RootId, Error> {
    let mut store = Arena::default();
    let id = store.intern(a, x).unwrap();
    let before = store.read(id).unwrap();
    let n = store.node_count();
    let result = store.replace(id, path, (b, y));
    assert_eq!(store.read(id).unwrap(), before);
    if result.is_err() {
        assert_eq!(n, store.node_count())
    }
    result
}

fn op(b: &mut AirBuilder, n: &str, t: Type, i: u32, x: &[usize]) -> usize {
    b.op(Op::builtin(n, t, i), x)
}

mod regions {
    use super::*;
    fn f() -> Type {
        Type::f32([])
    }

    fn v(n: u32) -> Type {
        Type::f32([Dim::Lit(n)])
    }

    fn nested(n: u32, shift: u32, flip: bool, depth: u32) -> (AirBuilder, usize) {
        let mut b = AirBuilder::new();
        let mut ys = vec![];
        for i in 0..n {
            let t = v(1 + (i + shift) % n);
            let x = op(&mut b, "const", t.clone(), 0, &[]);
            let y = op(&mut b, "const", f(), 0, &[]);
            let body = b.region(&[t], &[y]);
            let mut call = Op::builtin("call", f(), 0);
            call.role = Role::Mechanism("gate".into());
            let mut z = b.apply(call, &[body], &[x]);
            for k in 0..depth {
                let body = b.region(&[], &[z]);
                let mut outer = Op::builtin("call", f(), 0);
                outer.words[1] = if k + 1 == depth { i } else { 0 };
                z = b.apply(outer, &[body], &[]);
            }
            ys.push(z)
        }
        if flip {
            ys.reverse()
        }
        let root = b.region(&[], &ys);
        b.validate(root).unwrap();
        (b, root)
    }

    #[test]
    fn many_instances() {
        for n in 3..=5 {
            for d in [1, 2, 6] {
                let (b, r) = nested(n, 0, false, d);
                for flip in [true, false] {
                    for shift in 0..n {
                        let (c, q) = nested(n, shift, flip, d);
                        let e = replace(&b, r, &[], &c, q);
                        assert_eq!(e.is_ok(), shift == 0)
                    }
                }
            }
        }
    }

    fn named(tag: Role, alt: bool) -> (AirBuilder, usize) {
        let mut b = AirBuilder::new();
        let mut x = Op::builtin("input", f(), 1);
        let mut y = Op::builtin("input", Type::boolean(), 2);
        x.role = tag.clone();
        y.role = tag;
        let i = b.op(x, &[]);
        let j = b.op(y, &[]);
        let z = op(&mut b, if alt { "square" } else { "neg" }, f(), 0, &[i]);
        let t = op(&mut b, "where", f(), 0, &[j, i, z]);
        let r = b.region(&[], &[t]);
        b.validate(r).unwrap();
        (b, r)
    }

    #[test]
    fn inputs_no_op() {
        let (b, r) = named(Role::Input, false);
        assert!(replace(&b, r, &[], &b, r).is_ok())
    }

    #[test]
    fn inputs_rewrite() {
        for role in [Role::Value, Role::Input] {
            let (b, r) = named(role.clone(), false);
            let (c, q) = named(role, true);
            let root = replace(&b, r, &[], &c, q);
            let prim = replace(&b, r, &[0, 2], &c, 2);
            assert!(prim.is_ok());
            assert!(root.is_ok())
        }
    }

    fn cond_site(duplicate: bool, reverse: bool) -> (AirBuilder, usize) {
        let mut b = AirBuilder::new();
        let guard = op(&mut b, "input", Type::boolean(), 0, &[]);
        let mut arms = [1, 2].map(|j| {
            let x = op(&mut b, "const", v(j), 0, &[]);
            let y = op(&mut b, "const", f(), 0, &[]);
            let body = b.region(&[v(j)], &[y]);
            let mut o = Op::builtin("call", f(), 0);
            o.role = Role::Mechanism("gate".into());
            o.words[1] = if duplicate { 0 } else { j };
            let c = b.apply(o, &[body], &[x]);
            b.region(&[], &[c])
        });
        if reverse {
            arms.reverse()
        }
        let mut o = Op::builtin("cond", f(), 0);
        o.control = Some(Control::Cond);
        let y = b.apply(o, &arms, &[guard]);
        let root = b.region(&[], &[y]);
        b.validate(root).unwrap();
        (b, root)
    }

    #[test]
    fn local_branch_scope() {
        for duplicate in [false, true] {
            let (b, r) = cond_site(duplicate, false);
            let (c, q) = cond_site(duplicate, false);
            assert!(replace(&b, r, &[], &c, q).is_ok());
            assert!(replace(&b, r, &[], &b, r).is_ok());
            let (swapped, root) = cond_site(duplicate, true);
            // Anonymous arms have no identity. Their gates keep the same schema sets.
            assert!(replace(&b, r, &[], &swapped, root).is_ok())
        }
    }

    fn plus(a: Dim, b: Dim) -> Dim {
        Dim::Add(Box::new(a), Box::new(b))
    }

    fn scale(i: i64, x: Dim) -> Dim {
        Dim::Scale(i, Box::new(x))
    }

    fn lit(i: i64) -> Dim {
        scale(i, Dim::Lit(1))
    }

    fn zero() -> Dim {
        let n = Dim::Var("N".into());
        plus(n.clone(), scale(-1, n))
    }

    fn extent(ds: Vec<Dim>) -> bool {
        let mut b = AirBuilder::new();
        let x = op(&mut b, "input", Type::f32(ds), 0, &[]);
        let mut ar = Arena::default();
        let result = ar.intern(&b, x);
        if result.is_err() {
            assert_eq!(ar.node_count(), 0)
        }
        result.is_ok()
    }

    #[test]
    fn limits() {
        for k in [1, 2, 7, 31] {
            let max = (u64::MAX / (4 * k)) as i64;
            for i in [-2, -1, 0, 1, max - 1, max, max + 1] {
                let d = plus(zero(), lit(i));
                assert_eq!(extent(vec![d, Dim::Lit(k as u32)]), (0..=max).contains(&i));
            }
        }
    }

    #[test]
    fn inner_constants() {
        for k in [2, 3, 17] {
            let d = plus(zero(), lit(-1)).floor_div(k).unwrap();
            let y = plus(zero().modulo(k).unwrap(), lit(-1));
            let z = plus(zero(), scale(i64::MAX, Dim::Lit(2)))
                .floor_div(2)
                .unwrap();
            for v in [d, y, z] {
                assert!(!extent(vec![v]));
            }
        }
    }

    #[test]
    fn signed_intermediates() {
        let inner = plus(zero(), lit(-5));
        let quotient = inner.clone().floor_div(3).unwrap();
        let residue = inner.modulo(3).unwrap();
        assert_eq!(residue.extent(&Default::default()), Ok(Some(1)));
        assert_eq!(
            plus(quotient.clone(), lit(2)).extent(&Default::default()),
            Ok(Some(0))
        );
        let outer = plus(quotient, Dim::Var("K".into())).floor_div(2).unwrap();
        assert_eq!(outer.extent(&Default::default()), Ok(None));
        assert_eq!(outer.extent(&[("K".into(), 6)].into()), Ok(Some(2)));
    }
    pub(super) fn bounded_loop(flag: u32, maximum: u64, steps: Option<u32>) -> (AirBuilder, usize) {
        let mut b = AirBuilder::new();
        let x = op(&mut b, "input", f(), 0, &[]);
        let p = op(&mut b, "param", f(), 0, &[]);
        let y = op(&mut b, "const", Type::boolean(), flag, &[]);
        let pred = b.region(&[f()], &[y]);
        let sub = b.region(&[f()], &[p]);
        let mut w = Op::builtin("while", f(), 0);
        w.control = Some(Control::While { maximum, carry: 1 });
        let mut z = b.apply(w, &[pred, sub], &[if steps.is_some() { p } else { x }]);
        if let Some(count) = steps {
            let body = b.region(&[f(), f()], &[z]);
            let data = op(&mut b, "input", v(count), 1, &[]);
            let mut scan = Op::builtin("scan", f(), 0);
            scan.control = Some(Control::Scan {
                steps: Dim::Lit(count),
                axis: 0,
                reverse: false,
                carry: 1,
            });
            z = b.apply(scan, &[body], &[x, data])
        }
        b.validate(z).unwrap();
        (b, z)
    }

    #[test]
    fn loop_share() {
        for m in [0, 1, 100] {
            for s in [None, Some(0), Some(1), Some(3)] {
                for flag in [0, 1] {
                    let (b, r) = bounded_loop(flag, m, s);
                    let mut a = Arena::default();
                    let x = a.intern(&b, r).unwrap();
                    let y = a.intern(&b, r).unwrap();
                    let c = |id| {
                        let v = a.read(id).unwrap();
                        v.class(v.views().len() - 1).unwrap()
                    };
                    assert_eq!(c(x) == c(y), flag == 0)
                }
            }
        }
    }

    #[test]
    fn loop_edits() {
        for m in [0, 1, 100] {
            for s in [None, Some(0), Some(3)] {
                let (a, x) = bounded_loop(0, m, s);
                let (b, y) = bounded_loop(1, m, s);
                let mut p = if s.is_some() { vec![0, 0] } else { vec![] };
                let mut only = AirBuilder::new();
                let c = op(&mut only, "const", Type::boolean(), 1, &[]);
                let pred = only.region(&[f()], &[c]);
                let full = replace(&a, x, &[], &b, y);
                p.push(0);
                let sub = replace(&a, x, &p, &only, pred);
                p.push(0);
                let val = replace(&a, x, &p, &only, c);
                assert!(replace(&b, y, &[], &a, x).is_ok());
                for result in [full, sub, val] {
                    assert_eq!(
                        result,
                        Err(Error::Invalid(
                            "use only effect channels available at the site"
                        )),
                        "maximum {m} scan {s:?}"
                    );
                }
            }
        }
    }

    fn calls(ids: &[u32], copy: bool) -> (AirBuilder, usize) {
        let mut b = AirBuilder::new();
        let t = Type::Token("evt".into());
        let mut x = op(&mut b, "input", t.clone(), 0, &[]);
        let mut stored = None;
        for &id in ids {
            let body = if let (false, Some(r)) = (copy, stored) {
                r
            } else {
                let p = op(&mut b, "param", t.clone(), 0, &[]);
                let mut e = Op::builtin("emit", t.clone(), 0);
                e.def.effect = "visible(evt)".into();
                let y = b.op(e, &[p]);
                let r = b.region(std::slice::from_ref(&t), &[y]);
                stored = Some(r);
                r
            };
            let mut o = Op::builtin("call", t.clone(), 0);
            o.words[1] = id;
            x = b.apply(o, &[body], &[x]);
        }
        let r = b.region(&[], &[x]);
        b.validate(r).unwrap();
        (b, r)
    }

    #[test]
    fn add_instance() {
        let (a, x) = calls(&[0], false);
        for ids in [
            &[0, 0][..],
            &[0, 1],
            &[11, 12],
            &[0, 1, 2, 3],
            &[0, 0, 0, 0],
        ] {
            for copy in [false, true] {
                let (b, y) = calls(ids, copy);
                let result = replace(&a, x, &[], &b, y);
                assert!(result.is_ok(), "ids {ids:?}, copied {copy}, {result:?}");
                assert!(replace(&b, y, &[], &a, x).is_ok());
            }
        }
    }

    #[test]
    fn copy_instances() {
        for n in 1..=6 {
            let ids = (0..n).collect::<Vec<_>>();
            let (a, x) = calls(&ids, false);
            let (b, y) = calls(&ids, true);
            assert!(replace(&a, x, &[], &b, y).is_ok());
            assert!(replace(&b, y, &[], &a, x).is_ok());
        }
    }

    fn scan_slot(steps: u32, axis: usize) -> (AirBuilder, usize) {
        let mut b = AirBuilder::new();
        let x = op(&mut b, "input", f(), 0, &[]);
        let data = op(
            &mut b,
            "input",
            Type::f32([Dim::Lit(steps), Dim::Lit(4)]),
            1,
            &[],
        );
        let mut o = Op::builtin("scan", f(), 0);
        o.control = Some(Control::Scan {
            carry: 1,
            steps: Dim::Lit(if axis == 0 { steps } else { 4 }),
            axis,
            reverse: false,
        });
        o.role = Role::Mechanism("scan/state".into());
        let p = op(&mut b, "param", f(), 0, &[]);
        let r = b.region(&[f(), v(if axis == 0 { 4 } else { steps })], &[p]);
        let y = b.apply(o, &[r], &[x, data]);
        let root = b.region(&[], &[y]);
        b.validate(root).unwrap();
        (b, root)
    }

    #[test]
    fn scan_slot_formals() {
        let (a, x) = scan_slot(2, 0);
        let (b, y) = scan_slot(2, 1);
        let e = replace(&a, x, &[], &b, y);
        assert!(e.is_err())
    }

    #[test]
    fn scan_slot_actuals() {
        let (a, x) = scan_slot(2, 0);
        let (b, y) = scan_slot(3, 0);
        let e = replace(&a, x, &[], &b, y);
        assert!(e.is_err())
    }

    fn under_call(flag: u32) -> (AirBuilder, usize) {
        let mut c = AirBuilder::new();
        let p = op(&mut c, "param", f(), 0, &[]);
        let yes = op(&mut c, "const", Type::boolean(), flag, &[]);
        let test = c.region(&[f()], &[yes]);
        let body = c.region(&[f()], &[p]);
        let mut w = Op::builtin("while", f(), 0);
        w.control = Some(Control::While {
            maximum: 1,
            carry: 1,
        });
        let y = c.apply(w, &[test, body], &[p]);
        let r = c.region(&[f()], &[y]);
        let x = op(&mut c, "input", f(), 0, &[]);
        let mut call = Op::builtin("call", f(), 0);
        call.role = Role::Mechanism("tokenwise".into());
        let inner = c.apply(call, &[r], &[x]);
        let mut outer = Op::builtin("while", f(), 0);
        outer.control = Some(Control::While {
            maximum: 1,
            carry: 1,
        });
        let g = op(&mut c, "const", Type::boolean(), 1, &[]);
        let pred = c.region(&[f()], &[g]);
        let out = c.apply(outer, &[pred, body], &[inner]);
        c.validate(out).unwrap();
        (c, out)
    }

    #[test]
    fn inside_fault() {
        let (a, x) = under_call(0);
        let (b, y) = under_call(1);
        let e = replace(&a, x, &[], &b, y);
        assert!(e.is_err())
    }

    #[test]
    fn outer_fault_does_not_authorize_inner_predicate() {
        let (a, x) = under_call(0);
        let mut b = AirBuilder::new();
        let y = op(&mut b, "const", Type::boolean(), 1, &[]);
        // Outer while actual, call body, yield, inner predicate, literal.
        assert_eq!(
            replace(&a, x, &[2, 0, 0, 0, 0], &b, y),
            Err(Error::Invalid(
                "use only effect channels available at the site"
            ))
        );
        let no = op(&mut b, "const", Type::boolean(), 0, &[]);
        assert!(replace(&a, x, &[2, 0, 0, 0, 0], &b, no).is_ok());
    }

    #[test]
    fn insert_false_while() {
        let (a, x) = bounded_loop(0, 1, None);
        let mut b = AirBuilder::new();
        let y = op(&mut b, "input", f(), 0, &[]);
        let e = replace(&b, y, &[], &a, x);
        assert!(e.is_ok())
    }

    fn duplicate(mixed: bool) -> (AirBuilder, usize) {
        let mut b = AirBuilder::new();
        let mut ys = vec![];
        for i in 0..if mixed { 2 } else { 1 } {
            let ty = if i == 0 && mixed { v(3) } else { v(1) };
            let x = op(&mut b, "const", ty.clone(), 0, &[]);
            let y = op(&mut b, "const", f(), 0, &[]);
            let r = b.region(&[ty], &[y]);
            let mut gate = Op::builtin("call", f(), 0);
            gate.role = Role::Mechanism("gate".into());
            let z = b.apply(gate, &[r], &[x]);
            let outer = b.region(&[], &[z]);
            ys.push(b.apply(Op::builtin("call", f(), 0), &[outer], &[]));
        }
        if !mixed {
            ys.push(ys[0])
        }
        let r = b.region(&[], &ys);
        b.validate(r).unwrap();
        (b, r)
    }

    #[test]
    fn repeated_use() {
        let (a, x) = duplicate(false);
        let (b, y) = duplicate(true);
        let split = replace(&a, x, &[], &b, y);
        let combine = replace(&b, y, &[], &a, x);
        assert!(split.is_err() && combine.is_err())
    }
}
mod classes {
    use super::*;
    fn word() -> Type {
        Type::f32([Dim::Lit(1)])
    }

    fn key() -> Type {
        Type::Key("threefry2x32".into(), 1)
    }

    fn tok() -> Type {
        Type::Token("log".into())
    }

    fn historical(b: &mut AirBuilder, x: usize) -> usize {
        let mut o = Op::builtin("test.payload_observer", word(), 0);
        o.external = true;
        let d = &mut o.def;
        d.external_outputs = Some(1);
        d.rule = "declared signature".into();
        d.respects_nan = false;
        d.numerics = Numerics::Opaque;
        let mut bytes = 4u64.to_le_bytes().to_vec();
        bytes.extend(17u32.to_le_bytes());
        d.reference = blake3::derive_key("w1 worker artifact", &bytes);
        assert_eq!(o.info_flow(), InfoFlow::Opaque);
        b.op(o, &[x])
    }

    fn scan(b: &mut AirBuilder, x: usize, seq: usize, reverse: bool) -> usize {
        let p = op(b, "param", word(), 0, &[]);
        let body = b.region(&[word(), Type::f32([])], &[p]);
        let mut o = Op::builtin("scan", word(), 0);
        o.control = Some(Control::Scan {
            steps: Dim::Lit(1),
            axis: 0,
            carry: 1,
            reverse,
        });
        b.apply(o, &[body], &[x, seq])
    }

    fn wrapped(owner: &str, kind: &str, conditional: bool) -> (AirBuilder, usize, usize) {
        let mut b = AirBuilder::new();
        let ports = [word(), word()];
        let p = op(&mut b, "param", word(), 0, &[]);
        let q = op(&mut b, "param", word(), 1, &[]);
        let y = match kind {
            "scan" | "reverse" => scan(&mut b, p, q, kind == "reverse"),
            "opaque" => historical(&mut b, p),
            _ => {
                let mut c = Op::builtin("const", word(), 0);
                if kind == "global" {
                    c.role = Role::Mechanism("global".into())
                }
                b.op(c, &[])
            }
        };
        let leaf = b.region(&ports, &[y]);
        let y = if conditional {
            let mut c = Op::builtin("cond", word(), 0);
            c.control = Some(Control::Cond);
            let flag = op(&mut b, "const", Type::boolean(), 1, &[]);
            let alt = b.region(&ports, &[p]);
            b.apply(c, &[leaf, alt], &[flag, p, q])
        } else {
            let mut c = Op::builtin("call", word(), 0);
            c.words[1] = 101;
            b.apply(c, &[leaf], &[p, q])
        };
        let body = b.region(&ports, &[y]);
        let mut c = Op::builtin("call", word(), 0);
        c.role = Role::Mechanism(owner.into());
        let x = op(&mut b, "input", word(), 0, &[]);
        let d = op(&mut b, "input", word(), 1, &[]);
        let z = b.apply(c, &[body], &[x, d]);
        (b, z, leaf)
    }

    #[test]
    fn ordinary_wrappers_propagate_child_flow() {
        for conditional in [false, true] {
            for owner in ["tokenwise", "causal-mix"] {
                let (a, x, _) = wrapped(owner, "local", conditional);
                a.validate(x).unwrap();
                for kind in ["scan", "reverse", "global", "opaque"] {
                    let (b, y, body) = wrapped(owner, kind, conditional);
                    let fits = owner == "causal-mix" && matches!(kind, "scan" | "reverse");
                    for result in [
                        b.validate(y),
                        replace(&a, x, &[], &b, y).map(drop),
                        replace(&a, x, &[0, 0, 0], &b, body).map(drop),
                    ] {
                        assert_eq!(
                            result.is_ok(),
                            fits,
                            "{owner} {kind} conditional={conditional}: {result:?}"
                        );
                    }
                }
            }
        }
    }
    fn model(owner: &str, incoming: &str, depth: usize) -> (AirBuilder, usize, usize) {
        let mut b = AirBuilder::new();
        let p = op(&mut b, "param", word(), 0, &[]);
        let mut y = match incoming {
            "derived" => {
                let flag = op(&mut b, "const", Type::boolean(), 0, &[]);
                let arm = b.region(&[word()], &[p]);
                let mut c = Op::builtin("cond", word(), 0);
                c.control = Some(Control::Cond);
                b.apply(c, &[arm, arm], &[flag, p])
            }
            "tokenwise" => op(&mut b, "neg", word(), 0, &[p]),
            "scan/state" | "reverse" => {
                let seq = op(&mut b, "param", word(), 1, &[]);
                scan(&mut b, p, seq, incoming == "reverse")
            }
            "opaque" => historical(&mut b, p),
            "rng" => {
                let x = op(&mut b, "param", key(), 2, &[]);
                let mut o = Op::builtin("rng_bits", word(), 0);
                o.control = Some(Control::Random { stream: "s".into() });
                b.op(o, &[x])
            }
            _ => {
                let mut o = Op::builtin("neg", word(), 0);
                o.role = Role::Mechanism(incoming.into());
                b.op(o, &[p])
            }
        };
        let ports = [word(), word(), key()];
        let body = b.region(&ports, &[y]);
        let mut region = body;
        for i in 0..=depth {
            let mut call = Op::builtin("call", word(), 0);
            call.words[1] = i as u32;
            call.role = Role::Mechanism(if i == 0 { owner } else { "stochastic" }.into());
            if i == 0 && owner == "derived" {
                call.role = Role::Value;
            }
            let mut j = 0;
            let actual = ports.clone().map(|t| {
                j += 1;
                op(
                    &mut b,
                    if i == depth { "input" } else { "param" },
                    t,
                    j - 1,
                    &[],
                )
            });
            y = b.apply(call, &[region], &actual);
            region = b.region(&ports, &[y]);
        }
        (b, y, body)
    }
    const CLASSES: [(&str, usize); 7] = [
        ("derived", 0),
        ("tokenwise", 0),
        ("causal-mix", 1),
        ("scan/state", 1),
        ("global", 2),
        ("opaque", 2),
        ("stochastic", 3),
    ];
    #[test]
    fn matrix() {
        for (owner, max) in CLASSES {
            for (incoming, level) in CLASSES {
                let (a, x, _) = model(owner, "tokenwise", 0);
                let (b, _, body) = model(owner, incoming, 0);
                let result = replace(&a, x, &[0], &b, body);
                let rejected_for_flow = matches!(
                    &result,
                    Err(Error::Invalid(
                        "keep information flow within the site's class"
                    ))
                );
                let fits = owner == "derived" || level <= max;
                assert_eq!(rejected_for_flow, !fits);
                // These candidates tag a primitive with instance zero.
                // Reusing the owner's name adds a second, different schema.
                let changes_schema =
                    incoming == owner && matches!(incoming, "global" | "causal-mix" | "stochastic");
                assert_eq!(
                    result.is_ok(),
                    fits && !changes_schema,
                    "{owner} <- {incoming}: {result:?}"
                );
            }
        }
    }

    #[test]
    fn actual_nested() {
        for (owner, max) in CLASSES {
            for depth in [0, 1, 4] {
                for (incoming, level) in [
                    ("tokenwise", 0),
                    ("scan/state", 1),
                    ("opaque", 2),
                    ("rng", 3),
                ] {
                    let (a, x, _) = model(owner, "tokenwise", depth);
                    let (b, y, body) = model(owner, incoming, depth);
                    for (path, new) in [(vec![], y), (vec![0; depth * 2 + 1], body)] {
                        let result = replace(&a, x, &path, &b, new);
                        assert_eq!(
                            result.is_ok(),
                            (owner == "derived" || level <= max) && incoming != "rng",
                            "{owner} <- {incoming} at depth {depth}, path {path:?}, {result:?}"
                        )
                    }
                }
            }
        }
    }

    #[test]
    fn prior_flow_above_site() {
        for (owner, body) in [
            ("tokenwise", "scan/state"),
            ("tokenwise", "reverse"),
            ("tokenwise", "opaque"),
            ("causal-mix", "rng"),
            ("global", "rng"),
            ("global", "stochastic"),
        ] {
            let (a, x, _) = model(owner, body, 0);
            let mut arena = Arena::default();
            assert_eq!(
                a.validate(x),
                Err(Error::Invalid(
                    "keep information flow within the site's class"
                ))
            );
            assert!(arena.intern(&a, x).is_err());
            assert_eq!(arena.node_count(), 0);
        }
    }

    fn channel(kind: &str, inside: bool, outside: bool, reps: usize) -> (AirBuilder, usize) {
        let mut b = AirBuilder::new();
        let rng = kind == "rng";
        let ty = if rng { key() } else { tok() };
        let mut t = op(&mut b, "input", ty.clone(), 0, &[]);
        let mut p = op(&mut b, "param", ty.clone(), 0, &[]);
        let act = |b: &mut AirBuilder, x| {
            if rng {
                let d = op(
                    b,
                    "const",
                    Type::Scalar(Precision {
                        requested: DType::U32,
                        floor: None,
                        unit: None,
                    }),
                    31,
                    &[],
                );
                op(b, "fold_in", key(), 0, &[x, d])
            } else {
                let mut e = Op::builtin("emit", tok(), 0);
                e.def.effect = "visible(log)".into();
                b.op(e, &[x])
            }
        };
        if outside {
            t = act(&mut b, t)
        }
        if inside {
            for _ in 0..reps {
                p = act(&mut b, p)
            }
        }
        let r = b.region(std::slice::from_ref(&ty), &[p]);
        let mut call = Op::builtin("call", ty, 0);
        call.role = Role::Mechanism("stochastic".into());
        let y = b.apply(call, &[r], &[t]);
        let root = b.region(&[], &[y]);
        b.validate(root).unwrap();
        (b, root)
    }

    #[test]
    fn channel_scopes() {
        for k in ["rng", "visible"] {
            for (inside, outside) in [(true, false), (false, true), (false, false), (true, true)] {
                for (next, actual, n) in [
                    (true, false, 1),
                    (false, false, 0),
                    (true, true, 3),
                    (false, true, 1),
                ] {
                    let (a, x) = channel(k, inside, outside, 1);
                    let (b, y) = channel(k, next, actual, n);
                    let r = replace(&a, x, &[], &b, y);
                    assert_eq!(
                        r.is_ok(),
                        (!next || inside) && (!actual || inside || outside)
                    );
                }
            }
        }
    }

    fn tagged_leaf(inside: bool) -> (AirBuilder, usize, usize) {
        let mut b = AirBuilder::new();
        let x = op(&mut b, "input", word(), 0, &[]);
        let source = if inside { x } else { historical(&mut b, x) };
        let mut leaf = Op::builtin("neg", word(), 0);
        if inside {
            let mut holder = AirBuilder::new();
            let a = op(&mut holder, "input", word(), 0, &[]);
            let z = historical(&mut holder, a);
            if let Kind::Op(def) = &holder.rows()[z].kind {
                leaf = (**def).clone()
            }
        }
        leaf.role = Role::Mechanism("tokenwise".into());
        let y = b.op(leaf, &[source]);
        let r = b.region(&[], &[y]);
        (b, r, y)
    }

    #[test]
    fn leaf_flow() {
        let (a, x, _) = tagged_leaf(false);
        let (b, y, q) = tagged_leaf(true);
        assert!(b.validate(y).is_err());
        let root = replace(&a, x, &[], &b, y);
        let direct = replace(&a, x, &[0], &b, q);
        assert!(root.is_err() && direct.is_err())
    }

    fn two_channels(kind: &str) -> (AirBuilder, usize) {
        let mut b = AirBuilder::new();
        let a = Type::Token("a".into());
        let c = Type::Token("b".into());
        let x = op(&mut b, "input", a.clone(), 0, &[]);
        let y = op(&mut b, "input", c.clone(), 1, &[]);
        let mut e = Op::builtin("emit", Type::Tuple(vec![a, c]), 0);
        e.def.version = if kind == "a" {
            1
        } else if kind == "b" {
            2
        } else {
            3
        };
        e.def.effect = if kind == "both" {
            "visible(a),visible(b)".into()
        } else {
            format!("visible({kind})")
        };
        let z = b.op(e, &[x, y]);
        let r = b.region(&[], &[z]);
        b.validate(r).unwrap();
        (b, r)
    }

    #[test]
    fn channel_names() {
        for from in ["a", "b", "both"] {
            for to in ["a", "b", "both"] {
                let (a, x) = two_channels(from);
                let (b, y) = two_channels(to);
                let result = replace(&a, x, &[], &b, y);
                assert_eq!(result.is_ok(), from == to || from == "both");
            }
        }
    }

    fn declared_site(name: &str, with_scan: bool) -> (AirBuilder, usize) {
        let mut b = AirBuilder::new();
        let p = op(&mut b, "param", word(), 0, &[]);
        let seq = op(&mut b, "param", word(), 1, &[]);
        let value = if with_scan {
            scan(&mut b, p, seq, false)
        } else {
            p
        };
        let body = b.region(&[word(), word()], &[value]);
        let x = op(&mut b, "input", word(), 0, &[]);
        let data = op(&mut b, "input", word(), 1, &[]);
        let mut o = Op::builtin("call", word(), 0);
        o.role = Role::Mechanism(name.into());
        let y = b.apply(o, &[body], &[x, data]);
        (b, y)
    }

    #[test]
    fn slot_name() {
        for owner in [
            "causal-mix",
            "attention",
            "scan/state",
            "memory",
            "tokenwise",
        ] {
            let (a, x) = declared_site(owner, false);
            let (b, y) = declared_site(owner, true);
            let result = replace(&a, x, &[], &b, y);
            assert_eq!(result.is_ok(), matches!(owner, "causal-mix" | "scan/state"));
        }
    }

    #[test]
    fn preserve_same_level_name() {
        let (a, x) = declared_site("gate", false);
        let (b, y) = declared_site("mixer", false);
        let mut a = a;
        let mut b = b;
        let r = a.region(&[], &[x]);
        let q = b.region(&[], &[y]);
        b.validate(q).unwrap();
        let result = replace(&a, r, &[], &b, q);
        assert!(result.is_err())
    }

    #[test]
    fn lower_flow() {
        for (name, old) in [
            ("global", "opaque"),
            ("causal-mix", "scan/state"),
            ("stochastic", "rng"),
        ] {
            let (a, x, _) = model(name, old, 1);
            let (b, y, _) = model(name, "tokenwise", 1);
            let e = replace(&a, x, &[], &b, y);
            assert!(e.is_ok());
        }
    }

    #[test]
    fn simple_global() {
        for (name, want) in [
            ("global", true),
            ("opaque", true),
            ("tokenwise", false),
            ("causal-mix", false),
            ("scan/state", false),
            ("stochastic", true),
        ] {
            let (a, x, _) = model(name, "tokenwise", 0);
            let (b, y, _) = model(name, "opaque", 0);
            let e = replace(&a, x, &[], &b, y);
            assert_eq!(e.is_ok(), want)
        }
    }

    #[test]
    fn plain_loop_channel() {
        let (a, x) = crate::regions::bounded_loop(0, 1, None);
        let (b, y) = crate::regions::bounded_loop(1, 1, None);
        assert!(replace(&a, x, &[], &b, y).is_err());
        assert!(replace(&b, y, &[], &a, x).is_ok())
    }
}
