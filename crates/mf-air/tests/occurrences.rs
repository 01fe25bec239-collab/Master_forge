//! Bindings are local to the owning call or control occurrence.
use mf_air::*;
fn f() -> Type {
    Type::f32([])
}

fn v(n: u32) -> Type {
    Type::f32([Dim::Lit(n)])
}

fn op(b: &mut AirBuilder, n: &str, t: Type, i: u32, x: &[usize]) -> usize {
    b.op(Op::builtin(n, t, i), x)
}

fn edit((a, x): (AirBuilder, usize), path: &[usize], (b, y): (AirBuilder, usize)) -> bool {
    let mut store = Arena::default();
    a.validate(x).unwrap();
    if path.is_empty() {
        b.validate(y).unwrap();
    }
    let id = store.intern(&a, x).unwrap();
    let before = store.read(id).unwrap();
    let n = store.node_count();
    let result = store.replace(id, path, (&b, y));

    assert_eq!(store.read(id).unwrap(), before);
    if result.is_err() {
        assert_eq!(n, store.node_count())
    }
    result.is_ok()
}

fn check_root(old: (AirBuilder, usize), new: (AirBuilder, usize)) -> bool {
    edit(old, &[], new)
}

fn conds(both: bool, alter: bool, tag: bool) -> (AirBuilder, usize) {
    conditionals(both, alter, tag, false)
}

fn conditionals(both: bool, alter: bool, tag: bool, tagged_control: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let mut ys = vec![];
    for i in 1..=if both { 2 } else { 1 } {
        let g = op(&mut b, "input", Type::boolean(), i, &[]);
        let mut arg = vec![g];
        let (params, z) = if tag {
            let x = op(&mut b, "input", v(i), i + 2, &[]);
            arg.push(x);
            let mut p = Op::builtin("param", v(i), 0);
            p.role = Role::Input;
            let y = b.op(p, &[]);
            (vec![v(i)], y)
        } else {
            let x = op(&mut b, "const", v(i), 0, &[]);
            let y = op(&mut b, "const", f(), 0, &[]);
            let body = b.region(&[v(i)], &[y]);
            let mut o = Op::builtin("call", f(), 0);
            o.role = Role::Mechanism("gate".into());
            o.words[1] = i;
            (vec![], b.apply(o, &[body], &[x]))
        };
        let ty = if tag { v(i) } else { f() };
        let value = op(
            &mut b,
            if alter { "square" } else { "neg" },
            ty.clone(),
            0,
            &[z],
        );
        let arm = b.region(&params, &[value]);
        let alt = b.region(&params, &[z]);
        let mut o = Op::builtin("cond", ty, 0);
        o.control = Some(Control::Cond);
        if tagged_control {
            o.role = Role::Mechanism("tokenwise".into());
        }
        ys.push(b.apply(o, &[arm, alt], &arg));
    }
    let r = b.region(&[], &ys);
    (b, r)
}

#[test]
fn sibling_gates() {
    assert!(check_root(
        conds(false, false, false),
        conds(false, true, false)
    ));
    assert!(check_root(
        conds(true, false, false),
        conds(true, false, false)
    ))
}

#[test]
fn sibling_inputs() {
    assert!(check_root(
        conds(false, false, true),
        conds(false, true, true)
    ));
    assert!(check_root(
        conds(true, false, true),
        conds(true, true, true)
    ))
}

#[test]
fn sibling_tagged_controls() {
    for tag in [false, true] {
        let make = |alter| conditionals(true, alter, tag, true);
        assert!(check_root(make(false), make(false)));
        assert!(check_root(make(false), make(true)));
    }
}

fn emits(ids: &[u32], tag: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let t = Type::Token("evt".into());
    let mut x = op(&mut b, "input", t.clone(), 0, &[]);
    let mut p = Op::builtin("param", t.clone(), 0);
    if tag {
        p.role = Role::Input
    }
    let q = b.op(p, &[]);
    let mut e = Op::builtin("emit", t.clone(), 0);
    e.def.effect = "visible(evt)".into();
    let y = b.op(e, &[q]);
    let r = b.region(std::slice::from_ref(&t), &[y]);
    for &id in ids {
        let mut o = Op::builtin("call", t.clone(), 0);
        o.words[1] = id;
        x = b.apply(o, &[r], &[x]);
    }
    let r = b.region(&[], &[x]);
    (b, r)
}

#[test]
fn tagged_param() {
    for tag in [false, true] {
        for id in [0, 1] {
            assert!(check_root(emits(&[0], tag), emits(&[0, id], tag)))
        }
    }
}

fn wrap(keep: bool, add: bool, outline: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let word = || v(1);
    let x = op(&mut b, "input", word(), 0, &[]);
    let mut value = op(&mut b, "param", word(), 0, &[]);
    if keep {
        let p = op(&mut b, "param", word(), 0, &[]);
        let z = op(&mut b, "neg", word(), 0, &[p]);
        let inner = b.region(&[word()], &[z]);
        value = b.apply(Op::builtin("call", word(), 0), &[inner], &[value]);
    }
    if add {
        let p = if outline {
            op(&mut b, "param", word(), 0, &[])
        } else {
            value
        };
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
        let z = b.op(o, &[p]);
        value = if outline {
            let inner = b.region(&[word()], &[z]);
            let mut call = Op::builtin("call", word(), 0);
            call.words[1] = 1;
            b.apply(call, &[inner], &[value])
        } else {
            z
        };
    }
    let body = b.region(&[word()], &[value]);
    let mut o = Op::builtin("call", word(), 0);
    o.role = Role::Mechanism("global".into());
    let c = b.apply(o, &[body], &[x]);
    let r = b.region(&[], &[c]);
    (b, r)
}

#[test]
fn extra_call() {
    for keep in [false, true] {
        for outline in [false, true] {
            assert!(check_root(
                wrap(keep, false, false),
                wrap(keep, true, outline)
            ))
        }
    }
}

fn causal(keep: bool, add: bool, outline: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let x = op(&mut b, "input", f(), 0, &[]);
    let seq = op(&mut b, "input", v(3), 1, &[]);
    let mut value = op(&mut b, "param", f(), 0, &[]);
    let data = op(&mut b, "param", v(3), 1, &[]);
    if keep {
        let p = op(&mut b, "param", f(), 0, &[]);
        let z = op(&mut b, "neg", f(), 0, &[p]);
        let inner = b.region(&[f()], &[z]);
        value = b.apply(Op::builtin("call", f(), 0), &[inner], &[value]);
    }
    if add {
        let p = op(&mut b, "param", f(), 0, &[]);
        let q = op(&mut b, "param", f(), 1, &[]);
        let sum = op(&mut b, "add", f(), 0, &[p, q]);
        let loop_body = b.region(&[f(), f()], &[sum]);
        let mut o = Op::builtin("scan", f(), 0);
        o.control = Some(Control::Scan {
            steps: Dim::Lit(3),
            axis: 0,
            carry: 1,
            reverse: false,
        });
        let z = b.apply(o, &[loop_body], &[if outline { p } else { value }, data]);
        value = if outline {
            let inner = b.region(&[f(), v(3)], &[z]);
            let mut call = Op::builtin("call", f(), 0);
            call.words[1] = 1;
            b.apply(call, &[inner], &[value, data])
        } else {
            z
        };
    }
    let body = b.region(&[f(), v(3)], &[value]);
    let mut o = Op::builtin("call", f(), 0);
    o.role = Role::Mechanism("causal-mix".into());
    let c = b.apply(o, &[body], &[x, seq]);
    let r = b.region(&[], &[c]);
    b.validate(r).unwrap();
    (b, r)
}

#[test]
fn add_scan_call() {
    for keep in [false, true] {
        for outline in [false, true] {
            assert!(
                check_root(causal(keep, false, false), causal(keep, true, outline)),
                "keep {keep} outline {outline}"
            );
        }
    }
}

fn scan_pair(n: u32) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let mut yields = vec![];
    for i in 1..=n {
        let x = op(&mut b, "input", v(i), 2 * i, &[]);
        let data = op(
            &mut b,
            "input",
            Type::f32([Dim::Lit(2), Dim::Lit(i)]),
            2 * i + 1,
            &[],
        );
        let mut p = Op::builtin("param", v(i), 0);
        p.role = Role::Input;
        let carry = b.op(p, &[]);
        let q = op(&mut b, "param", v(i), 1, &[]);
        let sum = op(&mut b, "add", v(i), 0, &[carry, q]);
        let body = b.region(&[v(i), v(i)], &[sum]);
        let mut o = Op::builtin("scan", v(i), 0);
        o.control = Some(Control::Scan {
            steps: Dim::Lit(2),
            axis: 0,
            carry: 1,
            reverse: false,
        });
        yields.push(b.apply(o, &[body], &[x, data]));
    }
    let r = b.region(&[], &yields);
    b.validate(r).unwrap();
    (b, r)
}

#[test]
fn sibling_scans() {
    for n in [1, 2] {
        assert!(edit(scan_pair(n), &[], scan_pair(n)))
    }
}

fn bounded_loop(flag: u32) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let x = op(&mut b, "input", f(), 0, &[]);
    let p = op(&mut b, "param", f(), 0, &[]);
    let y = op(&mut b, "const", Type::boolean(), flag, &[]);
    let pred = b.region(&[f()], &[y]);
    let sub = b.region(&[f()], &[p]);
    let mut w = Op::builtin("while", f(), 0);
    w.control = Some(Control::While {
        maximum: 1,
        carry: 1,
    });
    let z = b.apply(w, &[pred, sub], &[x]);
    b.validate(z).unwrap();
    (b, z)
}

#[test]
fn remove_fault_below_root() {
    for path in [&[0][..], &[0, 0]] {
        let mut b = AirBuilder::new();
        let c = op(&mut b, "const", Type::boolean(), 0, &[]);
        let pred = b.region(&[f()], &[c]);
        assert!(edit(
            bounded_loop(1),
            path,
            (b, if path.len() == 1 { pred } else { c })
        ))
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
    o.role = Role::Mechanism("tokenwise".into());
    let y = b.apply(o, &arms, &[guard]);
    let root = b.region(&[], &[y]);
    b.validate(root).unwrap();
    (b, root)
}

#[test]
fn tagged_arm() {
    assert!(edit(cond_site(true, false), &[], cond_site(true, false)));
    assert!(!edit(cond_site(true, false), &[], cond_site(true, true)))
}

fn computation(b: &mut AirBuilder, scan: bool, tag: bool) -> usize {
    let mut input = Op::builtin("param", f(), 0);
    if tag {
        input.role = Role::Input
    }
    let p = b.op(input, &[]);
    let q = op(b, "param", v(3), 1, &[]);
    let y = if scan {
        let c = op(b, "param", f(), 0, &[]);
        let i = op(b, "param", f(), 1, &[]);
        let sum = op(b, "add", f(), 0, &[c, i]);
        let loop_body = b.region(&[f(), f()], &[sum]);
        let mut o = Op::builtin("scan", f(), 0);
        o.control = Some(Control::Scan {
            steps: Dim::Lit(3),
            axis: 0,
            carry: 1,
            reverse: false,
        });
        b.apply(o, &[loop_body], &[p, q])
    } else {
        op(b, "neg", f(), 0, &[p])
    };
    b.region(&[f(), v(3)], &[y])
}

fn derived(scans: &[bool], tag: bool, in_arm: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let a = op(&mut b, "param", f(), 0, &[]);
    let d = op(&mut b, "param", v(3), 1, &[]);
    let mut z = a;
    for (id, &scan) in scans.iter().enumerate() {
        let inner = computation(&mut b, scan, tag);
        let mut call = Op::builtin("call", f(), 0);
        call.words[1] = id as u32;
        z = b.apply(call, &[inner], &[z, d]);
    }
    if in_arm {
        let arm = b.region(&[f(), v(3)], &[z]);
        let guard = op(&mut b, "const", Type::boolean(), 1, &[]);
        let mut cond = Op::builtin("cond", f(), 0);
        cond.control = Some(Control::Cond);
        z = b.apply(cond, &[arm, arm], &[guard, a, d]);
    }
    let body = b.region(&[f(), v(3)], &[z]);
    let mut o = Op::builtin("call", f(), 0);
    o.role = Role::Mechanism("global".into());
    let x = op(&mut b, "input", f(), 0, &[]);
    let seq = op(&mut b, "input", v(3), 1, &[]);
    let c = b.apply(o, &[body], &[x, seq]);
    let r = b.region(&[], &[c]);
    b.validate(r).unwrap();
    (b, r)
}

#[test]
fn derived_bound_body() {
    for tag in [false, true] {
        assert!(!check_root(
            derived(&[false], tag, false),
            derived(&[true], tag, false)
        ))
    }
}

#[test]
fn inferred_limits_are_per_invocation() {
    for tag in [false, true] {
        for nested in [false, true] {
            let make = |scans: &[bool]| derived(scans, tag, nested);
            // An unrelated scan must neither widen nor lower the other call's limit.
            assert!(!check_root(make(&[false, true]), make(&[true, true])));
            assert!(check_root(make(&[false, true]), make(&[false, false])));
            assert!(check_root(make(&[false]), make(&[false, true])));
            assert!(check_root(make(&[]), make(&[false])));
        }
    }
}
