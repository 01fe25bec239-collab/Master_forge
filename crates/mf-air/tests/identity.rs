//! Explicit contracts are invariant under sibling insertion, DAG sharing
//! and operand reordering. All pairs below pass fresh validation.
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
    a.validate(x).unwrap();
    b.validate(y).unwrap();
    let mut store = Arena::default();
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

fn conditional(mode: u32, extra: bool, rev: bool, tag: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let x = op(&mut b, "input", f(), 0, &[]);
    let seq = op(&mut b, "input", v(3), 1, &[]);
    let ga = op(&mut b, "input", Type::boolean(), 2, &[]);
    let gb = op(&mut b, "input", Type::boolean(), 3, &[]);
    let a = op(&mut b, "param", f(), 0, &[]);
    let d = op(&mut b, "param", v(3), 1, &[]);
    let u = op(&mut b, "param", Type::boolean(), 2, &[]);
    let w = op(&mut b, "param", Type::boolean(), 3, &[]);
    let mut p = Op::builtin("param", f(), 0);
    if tag {
        p.role = Role::Input
    }
    let p = b.op(p, &[]);
    let q = op(&mut b, "param", v(3), 1, &[]);
    let y = if mode == 1 {
        let i = op(&mut b, "param", f(), 1, &[]);
        let sum = op(&mut b, "add", f(), 0, &[a, i]);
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
        op(&mut b, "neg", f(), 0, &[p])
    };
    let mut formals = vec![f(), v(3)];
    let mut actuals = vec![a, d];
    if mode == 2 {
        formals.pop();
        actuals.pop();
    }
    let inner = b.region(&formals, &[y]);
    let mut call = Op::builtin("call", f(), 0);
    call.words[1] = 17;
    let z = b.apply(call, &[inner], &actuals);
    let arm = b.region(&[f(), v(3)], &[z]);
    let alt = b.region(&[f(), v(3)], &[a]);
    let mut cond = Op::builtin("cond", f(), 0);
    cond.control = Some(Control::Cond);
    let retained = b.apply(cond.clone(), &[arm, alt], &[u, a, d]);
    let side = if extra {
        let sq = op(&mut b, "square", f(), 0, &[a]);
        let other = b.region(&[f(), v(3)], &[sq]);
        b.apply(cond, &[other, alt], &[w, a, d])
    } else {
        a
    };
    let mut xs = [side, retained];
    if rev {
        xs.reverse()
    }
    let sum = op(&mut b, "add", f(), 0, &xs);
    let body = b.region(&[f(), v(3), Type::boolean(), Type::boolean()], &[sum]);
    let mut o = Op::builtin("call", f(), 0);
    o.role = Role::mechanism("global", InfoFlow::Global);
    let c = b.apply(o, &[body], &[x, seq, ga, gb]);
    let r = b.region(&[], &[c]);
    b.validate(r).unwrap();
    (b, r)
}

#[test]
fn retained_under_cond() {
    let mut bad = vec![];
    for tag in [false, true] {
        for mode in 0..3 {
            for (old_side, side, rev) in [
                (false, false, false),
                (false, true, false),
                (false, true, true),
                (true, true, false),
                (true, true, true),
            ] {
                if edit(
                    conditional(0, old_side, false, tag),
                    &[],
                    conditional(mode, side, rev, tag),
                ) != (mode != 2)
                {
                    bad.push((tag, mode, old_side, side, rev))
                }
            }
        }
    }
    assert!(bad.is_empty(), "{bad:?}")
}

fn siblings(spec: &[(u32, u32, u32)]) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let mut ys = vec![];
    for &(owner, id, width) in spec {
        let g = op(&mut b, "input", Type::boolean(), owner, &[]);
        let y = op(&mut b, "const", f(), 0, &[]);
        let chosen = if width == 0 {
            y
        } else {
            let x = op(&mut b, "const", v(width), 0, &[]);
            let body = b.region(&[v(width)], &[y]);
            let mut o = Op::builtin("call", f(), 0);
            o.role = Role::mechanism("gate", InfoFlow::Tokenwise);
            o.words[1] = id;
            b.apply(o, &[body], &[x])
        };
        let arm = b.region(&[], &[chosen]);
        let alt = b.region(&[], &[y]);
        let mut o = Op::builtin("cond", f(), 0);
        o.control = Some(Control::Cond);
        ys.push(b.apply(o, &[arm, alt], &[g]));
    }
    let value = ys
        .into_iter()
        .reduce(|x, y| op(&mut b, "add", f(), 0, &[x, y]))
        .unwrap();
    let r = b.region(&[], &[value]);
    b.validate(r).unwrap();
    (b, r)
}

#[test]
fn reorder() {
    assert!(edit(
        siblings(&[(1, 11, 1), (2, 22, 2)]),
        &[],
        siblings(&[(2, 22, 2), (1, 11, 1)])
    ))
}

#[test]
fn insert_before() {
    assert!(edit(
        siblings(&[(1, 11, 1)]),
        &[],
        siblings(&[(2, 0, 0), (1, 11, 1)])
    ))
}

#[test]
fn schema_by_id() {
    assert!(!edit(
        siblings(&[(1, 11, 1), (2, 22, 2)]),
        &[],
        siblings(&[(2, 22, 1), (1, 11, 2)])
    ))
}

fn calls(spec: &[(u32, bool)], tag: bool, chain: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let a = op(&mut b, "param", f(), 0, &[]);
    let d = op(&mut b, "param", v(3), 1, &[]);
    let mut ys = vec![];
    for &(id, scan) in spec {
        let mut input = Op::builtin("param", f(), 0);
        if tag {
            input.role = Role::Input
        }
        let p = b.op(input, &[]);
        let q = op(&mut b, "param", v(3), 1, &[]);
        let y = if scan {
            let c = op(&mut b, "param", f(), 0, &[]);
            let i = op(&mut b, "param", f(), 1, &[]);
            let sum = op(&mut b, "add", f(), 0, &[c, i]);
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
            op(&mut b, "neg", f(), 0, &[p])
        };
        let inner = b.region(&[f(), v(3)], &[y]);
        let mut call = Op::builtin("call", f(), 0);
        call.words[1] = id;
        let x = if chain {
            ys.last().copied().unwrap_or(a)
        } else {
            a
        };
        ys.push(b.apply(call, &[inner], &[x, d]));
    }
    let z = if chain {
        ys.pop().unwrap()
    } else {
        ys.into_iter()
            .reduce(|x, y| op(&mut b, "add", f(), 0, &[x, y]))
            .unwrap()
    };
    let body = b.region(&[f(), v(3)], &[z]);
    let mut o = Op::builtin("call", f(), 0);
    o.role = Role::mechanism("global", InfoFlow::Global);
    let x = op(&mut b, "input", f(), 0, &[]);
    let seq = op(&mut b, "input", v(3), 1, &[]);
    let c = b.apply(o, &[body], &[x, seq]);
    let r = b.region(&[], &[c]);
    b.validate(r).unwrap();
    (b, r)
}

#[test]
fn pair() {
    let mut failures = vec![];
    for tag in [false, true] {
        for chain in [false, true] {
            for id in [0, 1] {
                for earlier in [false, true] {
                    let mut spec = [(0, false), (id, true)];
                    if earlier {
                        spec.reverse()
                    }
                    let result = edit(
                        calls(&[(0, false)], tag, chain),
                        &[],
                        calls(&spec, tag, chain),
                    );
                    if !result {
                        failures.push((tag, chain, spec));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}")
}

#[test]
fn retain() {
    for tag in [false, true] {
        for chain in [false, true] {
            for earlier in [false, true] {
                let mut spec = [(0, true), (1, false)];
                if earlier {
                    spec.reverse()
                }
                assert!(edit(
                    calls(&[(0, false)], tag, chain),
                    &[],
                    calls(&spec, tag, chain)
                ))
            }
        }
    }
}

fn dag(append: bool, rev: bool, tag: bool, other: u32, second: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let x = op(&mut b, "input", f(), 0, &[]);
    let seq = op(&mut b, "input", v(3), 1, &[]);
    let a = op(&mut b, "param", f(), 0, &[]);
    let d = op(&mut b, "param", v(3), 1, &[]);
    let mut p = Op::builtin("param", f(), 0);
    if tag {
        p.role = Role::Input
    }
    let p = b.op(p, &[]);
    let q = op(&mut b, "param", v(3), 1, &[]);
    let n = op(&mut b, "neg", f(), 0, &[p]);
    let inner = b.region(&[f(), v(3)], &[n]);
    let retained = b.apply(Op::builtin("call", f(), 0), &[inner], &[a, d]);
    let more = if append {
        let i = op(&mut b, "param", f(), 1, &[]);
        let sum = op(&mut b, "add", f(), 0, &[a, i]);
        let loop_body = b.region(&[f(), f()], &[sum]);
        let mut o = Op::builtin("scan", f(), 0);
        o.control = Some(Control::Scan {
            steps: Dim::Lit(3),
            axis: 0,
            carry: 1,
            reverse: false,
        });
        let y = b.apply(o, &[loop_body], &[p, q]);
        let body = b.region(&[f(), v(3)], &[y]);
        let mut call = Op::builtin("call", f(), 0);
        call.words[1] = other;
        b.apply(call, &[body], &[retained, d])
    } else {
        retained
    };
    let mut xs = [retained, more];
    if rev {
        xs.reverse()
    }
    let z = if second {
        op(&mut b, "add", f(), 0, &xs)
    } else {
        more
    };
    let body = b.region(&[f(), v(3)], &[z]);
    let mut o = Op::builtin("call", f(), 0);
    o.role = Role::mechanism("global", InfoFlow::Global);
    let c = b.apply(o, &[body], &[x, seq]);
    let r = b.region(&[], &[c]);
    b.validate(r).unwrap();
    (b, r)
}

#[test]
fn shared_dag() {
    let mut bad = vec![];
    for tag in [false, true] {
        for other in [0, 1] {
            for rev in [false, true] {
                if !edit(
                    dag(false, rev, tag, other, true),
                    &[],
                    dag(true, rev, tag, other, true),
                ) {
                    bad.push((tag, other, rev))
                }
            }
        }
    }
    assert!(bad.is_empty(), "{bad:?}")
}

#[test]
fn appended() {
    for tag in [false, true] {
        for other in [0, 1] {
            assert!(edit(
                dag(false, false, tag, other, false),
                &[],
                dag(true, false, tag, other, false)
            ))
        }
    }
}

fn formal(role: Role, two: bool, id: u32) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let mut p = Op::builtin("param", f(), 0);
    p.role = role;
    let p = b.op(p, &[]);
    let mut sig = vec![f()];
    let x = op(&mut b, "input", f(), 0, &[]);
    let mut args = vec![x];
    if two {
        sig.push(f());
        args.push(x)
    }
    let body = b.region(&sig, &[p]);
    let mut call = Op::builtin("call", f(), 0);
    call.words[1] = id;
    let z = b.apply(call, &[body], &args);
    let r = b.region(&[], &[z]);
    b.validate(r).unwrap();
    (b, r)
}

#[test]
fn signature() {
    for tag in [Role::Input, Role::Value] {
        assert!(!edit(
            formal(tag.clone(), false, 0),
            &[],
            formal(tag, true, 0)
        ))
    }
}

#[test]
fn role_change() {
    assert!(!edit(
        formal(Role::Input, false, 0),
        &[],
        formal(Role::Value, false, 0)
    ))
}

fn gate(have: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let x = op(&mut b, "input", f(), 0, &[]);
    let y = if have {
        let p = op(&mut b, "param", f(), 0, &[]);
        let neg = op(&mut b, "neg", f(), 0, &[p]);
        let inner = b.region(&[f()], &[neg]);
        let mut gate = Op::builtin("call", f(), 0);
        gate.role = Role::mechanism("gate", InfoFlow::Tokenwise);
        gate.words[1] = 7;
        let q = b.apply(gate, &[inner], &[p]);
        let outer = b.region(&[f()], &[q]);
        b.apply(Op::builtin("call", f(), 0), &[outer], &[x])
    } else {
        op(&mut b, "neg", f(), 0, &[x])
    };
    let r = b.region(&[], &[y]);
    b.validate(r).unwrap();
    (b, r)
}

#[test]
fn keep_nested_gate() {
    assert!(!edit(gate(true), &[], gate(false)))
}

// One invocation number can expose several signatures. Neither a duplicate
// occurrence nor a permutation changes that set.
fn repeated(widths: &[u32]) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let mut outputs = Vec::new();
    for &width in widths {
        let x = op(&mut b, "const", v(width), 0, &[]);
        let y = op(&mut b, "const", f(), 0, &[]);
        let body = b.region(&[v(width)], &[y]);
        let mut call = Op::builtin("call", f(), 0);
        call.words[1] = 17;
        outputs.push(b.apply(call, &[body], &[x]));
    }
    let root = b.region(&[], &outputs);
    (b, root)
}

#[test]
fn repeated_schema_set() {
    let before = || repeated(&[1, 2, 1]);
    assert!(edit(before(), &[], repeated(&[2, 1, 2])));
    assert!(!edit(before(), &[], repeated(&[1, 1, 1])));
    assert!(!edit(before(), &[], repeated(&[1, 2, 3])));
}

#[test]
fn new_and_removed_identities() {
    assert!(edit(gate(false), &[], gate(true)));
    assert!(edit(
        formal(Role::Input, false, 17),
        &[],
        formal(Role::Value, true, 23)
    ));
}

#[test]
fn formal_role_at_body_boundary() {
    let (mut b, root) = formal(Role::Value, false, 17);
    let body = b.rows()[root].links[0];
    let body = b.rows()[body].links[0];
    let mut store = Arena::default();
    let (a, x) = formal(Role::Input, false, 17);
    let id = store.intern(&a, x).unwrap();
    let count = store.node_count();
    assert!(store.replace(id, &[0, 0], (&b, body)).is_err());
    assert_eq!(store.node_count(), count);
    let mut p = Op::builtin("param", f(), 0);
    p.role = Role::Input;
    let param = b.op(p, &[]);
    let same = b.region(&[f()], &[param]);
    assert!(store.replace(id, &[0, 0], (&b, same)).is_ok());
}
