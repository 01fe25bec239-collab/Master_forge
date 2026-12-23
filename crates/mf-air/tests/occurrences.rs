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
            o.role = Role::mechanism("gate", InfoFlow::Tokenwise);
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
            o.role = Role::mechanism("tokenwise", InfoFlow::Tokenwise);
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
    o.role = Role::mechanism("global", InfoFlow::Global);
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
    o.role = Role::mechanism("causal-mix", InfoFlow::CausalMix);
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

fn cond_site(
    tag: Option<u32>,
    call_role: Role,
    call_id: u32,
    reverse: bool,
) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let guard = op(&mut b, "input", Type::boolean(), 0, &[]);
    let mut arms = [1, 2].map(|j| {
        let x = op(&mut b, "const", v(j), 0, &[]);
        let y = op(&mut b, "const", f(), 0, &[]);
        let body = b.region(&[v(j)], &[y]);
        let mut o = Op::builtin("call", f(), 0);
        o.role = call_role.clone();
        o.words[1] = call_id;
        let c = b.apply(o, &[body], &[x]);
        b.region(&[], &[c])
    });
    if reverse {
        arms.reverse()
    }
    let mut o = Op::builtin("cond", f(), 0);
    o.control = Some(Control::Cond);
    if let Some(id) = tag {
        o.role = Role::mechanism("tokenwise", InfoFlow::Tokenwise);
        o.words[1] = id;
    }
    let y = b.apply(o, &arms, &[guard]);
    let root = b.region(&[], &[y]);
    b.validate(root).unwrap();
    (b, root)
}

#[test]
fn tagged_arm() {
    let make = |reverse| {
        cond_site(
            Some(0),
            Role::mechanism("gate", InfoFlow::Tokenwise),
            0,
            reverse,
        )
    };
    assert!(check_root(make(false), make(false)));
    assert!(!check_root(make(false), make(true)));
}

#[test]
fn ordered_by_tag() {
    for role in [Role::Value, Role::mechanism("gate", InfoFlow::Tokenwise)] {
        let make = |tag, reverse| cond_site(tag, role.clone(), 7, reverse);
        // Both arms yield scalars. Only the call's argument width changes sides.
        assert!(!check_root(make(Some(31), false), make(Some(31), true)));
        assert!(check_root(make(None, false), make(None, true)));
    }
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
    o.role = Role::mechanism("global", InfoFlow::Global);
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
        assert!(check_root(
            derived(&[false], tag, false),
            derived(&[true], tag, false)
        ))
    }
}

#[test]
fn ordinary_calls_use_the_enclosing_class() {
    for tag in [false, true] {
        for nested in [false, true] {
            let make = |scans: &[bool]| derived(scans, tag, nested);
            // The enclosing global slot permits either implementation.
            assert!(check_root(make(&[false, true]), make(&[true, true])));
            assert!(check_root(make(&[false, true]), make(&[false, false])));
            assert!(check_root(make(&[false]), make(&[false, true])));
            assert!(check_root(make(&[]), make(&[false])));
        }
    }
}

fn pair_of_controls(extra: bool, repeated: bool, tagged: bool, rev: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let mut outputs = vec![];
    for i in 0..=1 {
        if i == 1 && !extra {
            outputs.push(op(&mut b, "const", f(), 0, &[]));
            continue;
        }
        let guard = op(&mut b, "input", Type::boolean(), i, &[]);
        let mut arms = [1, 2].map(|width| {
            let t = v(width);
            let x = b.op(Op::builtin("const", t.clone(), 0), &[]);
            let z = b.op(Op::builtin("const", f(), 0), &[]);
            let r = b.region(&[t], &[z]);
            let mut o = Op::builtin("call", f(), 0);
            o.role = Role::mechanism("gate", InfoFlow::Tokenwise);
            o.words[1] = if repeated { 7 } else { width + 10 };
            let s = b.apply(o, &[r], &[x]);
            b.region(&[], &[s])
        });
        if i == 1 && rev {
            arms.reverse()
        }
        let mut c = Op::builtin("cond", f(), 0);
        c.control = Some(Control::Cond);
        if tagged {
            c.role = Role::mechanism("tokenwise", InfoFlow::Tokenwise);
            c.words[1] = 31 + i
        }
        outputs.push(b.apply(c, &arms, &[guard]));
    }
    let sum = b.op(Op::builtin("add", f(), 0), &outputs);
    let r = b.region(&[], &[sum]);
    b.validate(r).unwrap();
    (b, r)
}

#[test]
fn independent_controls_can_share_gate_schemas() {
    for repeated in [false, true] {
        for tagged in [false, true] {
            for reverse in [false, true] {
                let make = |extra| pair_of_controls(extra, repeated, tagged, reverse);
                assert!(
                    check_root(make(false), make(true)),
                    "repeated={repeated} tagged={tagged} reverse={reverse}"
                );
                if !tagged {
                    assert!(check_root(make(true), make(false)));
                }
            }
        }
    }
}

fn producer(kind: &str, id: u32, role: Role, boolean: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let t = if boolean { Type::boolean() } else { f() };
    let mut value = Op::builtin(kind, t.clone(), if kind == "input" { id } else { 0 });
    value.role = role;
    let p = if kind == "call" {
        let y = op(&mut b, "const", t, 0, &[]);
        let body = b.region(&[], &[y]);
        value.words[1] = id;
        b.apply(value, &[body], &[])
    } else {
        b.op(value, &[])
    };
    let z = op(&mut b, "const", f(), 0, &[]);
    let y = if boolean {
        let q = op(&mut b, "const", f(), 1, &[]);
        op(&mut b, "where", f(), 0, &[p, z, q])
    } else {
        op(&mut b, "add", f(), 0, &[p, z])
    };
    let r = b.region(&[], &[y]);
    (b, r)
}

#[test]
fn numbered_source_type() {
    for role in [Role::Input, Role::Value] {
        let make = |boolean| producer("input", 17, role.clone(), boolean);
        assert!(!check_root(make(false), make(true)));
    }
}

#[test]
fn retain_number_across_annotations() {
    let old = || producer("input", 17, Role::Value, false);
    let boolean = |number| producer("input", number, Role::Input, true);
    assert!(!check_root(old(), boolean(17)));
    assert!(check_root(old(), boolean(18)));
}

#[test]
fn retain_input() {
    let make = |role: Option<Role>| {
        let mut b = AirBuilder::new();
        let y = if let Some(role) = role {
            let mut input = Op::builtin("input", f(), 17);
            input.role = role;
            let x = b.op(input, &[]);
            op(&mut b, "neg", f(), 0, &[x])
        } else {
            op(&mut b, "const", f(), 0, &[])
        };
        let root = b.region(&[], &[y]);
        (b, root)
    };
    assert!(!check_root(make(Some(Role::Input)), make(None)));
    assert!(check_root(make(Some(Role::Value)), make(None)));
}

#[test]
fn binding_on_input() {
    let param = Role::Parameter {
        slot: 11,
        instance: 4,
    };
    let make = |role| producer("input", 17, role, false);
    assert!(check_root(make(param.clone()), make(param.clone())));
    assert!(!check_root(make(param), make(Role::Value)));
}

#[test]
fn parameter_survives_a_change_of_producer() {
    let param = Role::Parameter {
        slot: 11,
        instance: 4,
    };
    for first in ["call", "weight"] {
        let old = || producer(first, 9, param.clone(), false);
        for next in ["call", "weight"] {
            assert!(check_root(old(), producer(next, 10, param.clone(), false)));
            assert!(!check_root(old(), producer(next, 10, param.clone(), true)));
        }
    }
    assert!(!check_root(
        producer("call", 9, param, false),
        producer("call", 9, Role::Value, false)
    ));
}

fn annotated_call(id: u32, role: Role, index: Option<u32>) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let args = [0, 1].map(|j| {
        let mut p = Op::builtin("param", f(), j);
        if index == Some(j) {
            p.role = Role::Input;
        }
        b.op(p, &[])
    });
    let z = op(&mut b, "add", f(), 0, &args);
    let inner = b.region(&[f(), f()], &[z]);
    let x = op(&mut b, "input", f(), 0, &[]);
    let mut c = Op::builtin("call", f(), 0);
    c.words[1] = id;
    c.role = role;
    let y = b.apply(c, &[inner], &[x, x]);
    let r = b.region(&[], &[y]);
    (b, r)
}

#[test]
fn formal_role_follows_its_index() {
    let make = |id, index| annotated_call(id, Role::Value, index);
    assert!(!check_root(make(9, Some(0)), make(9, Some(1))));
    assert!(check_root(make(9, Some(0)), make(10, None)));
}

#[test]
fn mechanism_preserves_formal_roles() {
    let make = |index| annotated_call(9, Role::mechanism("gate", InfoFlow::Tokenwise), index);
    assert!(!check_root(make(Some(0)), make(None)));
}

#[test]
fn named_call() {
    let param = Role::Parameter {
        slot: 11,
        instance: 4,
    };
    let old = || annotated_call(9, param.clone(), Some(0));
    assert!(!check_root(old(), annotated_call(9, Role::Value, Some(0))));
    assert!(!check_root(old(), annotated_call(9, param.clone(), None)));
    // A different call may use different formals for the same named result.
    assert!(check_root(old(), annotated_call(10, param.clone(), None)));
    assert!(check_root(
        old(),
        producer("weight", 0, param.clone(), false)
    ));
}

fn arm_formal(tag: bool, inner_call: bool, select: bool) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let mut q = Op::builtin("param", f(), 0);
    if tag {
        q.role = Role::Input
    }
    let p = b.op(q, &[]);
    let r = b.region(&[f()], &[p]);
    let x = b.op(
        Op::builtin(if inner_call { "param" } else { "input" }, f(), 0),
        &[],
    );
    let z = b.op(Op::builtin("const", f(), 0), &[]);
    let alt = b.region(&[f()], &[z]);
    let flag = b.op(Op::builtin("const", Type::boolean(), 1), &[]);
    let mut op = Op::builtin("cond", f(), 0);
    op.control = Some(Control::Cond);
    let c = b.apply(op, &[r, alt], &[flag, x]);
    let root = if inner_call {
        let body = b.region(&[f()], &[c]);
        let a = b.op(Op::builtin("input", f(), 0), &[]);
        b.apply(Op::builtin("call", f(), 0), &[body], &[a])
    } else {
        c
    };
    b.validate(root).unwrap();
    (b, if select { p } else { root })
}

#[test]
fn anonymous_arm_formal_can_be_reannotated() {
    assert!(edit(
        arm_formal(false, false, false),
        &[0, 0],
        arm_formal(true, false, true)
    ))
}

#[test]
fn arm_annotation_is_local_to_the_control() {
    assert!(edit(
        arm_formal(false, true, false),
        &[],
        arm_formal(true, true, false)
    ))
}

#[test]
fn a_fault_in_the_outer_loop_cannot_mask_a_new_inner_fault() {
    let nested = |flag| {
        let (mut b, x) = bounded_loop(flag);
        let p = op(&mut b, "param", f(), 0, &[]);
        let body = b.region(&[f()], &[p]);
        let c = op(&mut b, "const", Type::boolean(), 1, &[]);
        let pred = b.region(&[f()], &[c]);
        let mut w = Op::builtin("while", f(), 0);
        w.control = Some(Control::While {
            maximum: 1,
            carry: 1,
        });
        let z = b.apply(w, &[pred, body], &[x]);
        b.validate(z).unwrap();
        (b, z)
    };
    // The full candidate is valid even though the narrow edit adds Fault.
    nested(1);
    let mut b = AirBuilder::new();
    let c = op(&mut b, "const", Type::boolean(), 1, &[]);
    assert!(!edit(nested(0), &[2, 0, 0], (b, c)));
    assert!(!edit(nested(0), &[2], bounded_loop(1)));
}

#[test]
fn tap_only_node_binds_its_ordered_digest_outside_the_primal() {
    use learning::{Body, Learning, Mode, Signal};
    let mut graph = AirBuilder::new();
    let t = f();
    let x = op(&mut graph, "input", t.clone(), 0, &[]);
    let extra = op(&mut graph, "square", t.clone(), 0, &[x]);
    let digest = graph.ordered(extra).unwrap();
    let flag = Type::boolean();
    let other = op(&mut graph, "const", flag.clone(), 1, &[]);
    let root = graph.region(&[], &[x]);
    let mut record = Learning {
        model: Body {
            graph: &graph,
            root,
        },
        objective: None,
        signals: vec![
            Signal {
                mode: Mode::Tap,
                site: other,
                port: 0,
                ty: &flag,
            },
            Signal {
                mode: Mode::Tap,
                site: extra,
                port: 0,
                ty: &t,
            },
        ],
        parts: vec![],
        contexts: vec![],
        updates: vec![],
    };
    assert!(matches!(record.check(), Err(Error::Unsupported(_))));
    record.signals.remove(0);
    let text = record.check().unwrap();
    assert!(text.contains("roots=[0]"));
    assert!(text.contains(&format!("site=1 ordered={digest}")));
}

#[test]
fn gradient_diagnostics_do_not_renumber_a_tapped_definition() {
    use learning::{Body, Learning, Mode, Signal};
    let make = |reverse| {
        let t = f();
        let mut graph = AirBuilder::new();
        let mut inputs = [0, 1];
        if reverse {
            inputs.reverse();
        }
        let xs = inputs.map(|j| op(&mut graph, "input", t.clone(), j, &[]));
        let sqrt = Op::new(
            registry::lookup("sqrt", 1).unwrap().clone(),
            t.clone(),
            [0; 2],
        );
        let mut ys = xs.map(|x| graph.op(sqrt.clone(), &[x]));
        if reverse {
            ys.reverse();
        }
        let root = graph.region(&[], &ys);
        let mut objective = AirBuilder::new();
        let mut loss = Op::builtin("param", t.clone(), 0);
        loss.role = Role::Objective;
        let l = objective.op(loss, &[]);
        let o = objective.region(&[t.clone(), t.clone()], &[l]);
        Learning {
            model: Body {
                graph: &graph,
                root,
            },
            objective: Some(Body {
                graph: &objective,
                root: o,
            }),
            signals: [Mode::Gradient, Mode::Tap]
                .map(|mode| Signal {
                    mode,
                    site: ys[0],
                    port: 0,
                    ty: &t,
                })
                .into(),
            parts: vec![],
            contexts: vec![],
            updates: vec![],
        }
        .check()
        .unwrap()
    };
    assert!(make(false) == make(true));
}

/// A rule for the derivative in another design says nothing about this model.
#[test]
fn a_record_is_empty_whatever_another_design_holds() {
    use learning::{Body, Learning};
    let check = |own: bool, beside: bool, wrong: bool| {
        let mut g = AirBuilder::new();
        let design = |g: &mut AirBuilder, slot, bound| {
            let p = op(g, "param", f(), 0, &[]);
            let y = op(g, "square", f(), 0, &[p]);
            if bound {
                g.bind(y, [7; 32]).unwrap()
            }
            // The operation can be in a region that the model runs.
            let body = g.region(&[f()], &[y]);
            let x = op(g, "input", f(), slot, &[]);
            let y = g.apply(Op::builtin("call", f(), 0), &[body], &[x]);
            g.region(&[], &[y])
        };
        let root = design(&mut g, 0, own);
        design(&mut g, 1, beside);
        let mut links = g.rows()[root].links.clone();
        if wrong {
            links.push(99)
        }
        let root = g.region(&[], &links);
        let record = Learning {
            model: Body { graph: &g, root },
            objective: None,
            signals: vec![],
            parts: vec![],
            contexts: vec![],
            updates: vec![],
        };
        record.check().map(drop)
    };
    let empty = Err(Error::Invalid(
        "empty learning record not checked: declare a signal, rule or objective",
    ));
    for beside in [false, true] {
        assert_eq!(check(true, beside, false), Ok(()), "{beside}");
        assert_eq!(check(false, beside, false), empty, "{beside}");
        assert_eq!(check(false, beside, true), empty, "{beside}");
        let dangling = Err(Error::Invalid("replace a dangling link"));
        assert_eq!(check(true, beside, true), dangling, "{beside}");
    }
}
