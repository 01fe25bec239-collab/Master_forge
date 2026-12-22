use ElementType::*;
use mf_sdk::air::sdk::*;
use mf_wire::record::Proposal;
use proposal_harness::{GRAPH, LEARNING, check};

fn local() -> Proposal {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let rate = b.scalar(F32, None);
    let x = b.input(t, 0);
    let w = b.weight(t, 7, 0);
    let model = b.region(&[], &[x, w]);
    let tap = b.param(t, 1);
    let rate_node = b.param(rate, 2);
    let rule = b.region(&[t, t, rate], &[tap, rate_node]);
    b.learning(model, None);
    let sig = b.signal(SignalKind::Tap, x, 0, t);
    let slot = b.part(7, 0, PartGroup::Local);
    let ctx = b.context("rate", Scope::Rule, rate);
    b.update(rule, &[sig], &[slot], &[ctx], None);
    b.finish().unwrap()
}
#[test]
fn typed_signals_and_single_writers() {
    let p = local();
    check(&p).unwrap();
    for mutate in [
        |l: &mut mf_wire::record::Learning| l.signals[0].r#type = Some(1),
        |l: &mut mf_wire::record::Learning| l.contexts[0].r#type = Some(0),
        |l: &mut mf_wire::record::Learning| l.signals[0].port = Some(1),
        |l: &mut mf_wire::record::Learning| l.signals[0].node = Some(2),
        |l: &mut mf_wire::record::Learning| l.signals[0].kind = Some(SignalKind::Gradient as i32),
        |l: &mut mf_wire::record::Learning| l.parts[0].group = Some(PartGroup::Frozen as i32),
        |l: &mut mf_wire::record::Learning| l.updates[0].after = Some(0),
        |l: &mut mf_wire::record::Learning| l.updates[0].writes.clear(),
        |l: &mut mf_wire::record::Learning| l.updates.push(l.updates[0].clone()),
        |l: &mut mf_wire::record::Learning| l.parts.push(l.parts[0]),
    ] {
        let mut bad = p.clone();
        mutate(bad.learning.as_mut().unwrap());
        assert_eq!(check(&bad).unwrap_err().code, LEARNING);
    }
    let mut reordered = p.clone();
    reordered.types.swap(0, 1);
    for n in &mut reordered.nodes {
        n.r#type = Some(1 - n.r#type())
    }
    reordered.regions[1].parameters = vec![1, 1, 0];
    let l = reordered.learning.as_mut().unwrap();
    l.signals[0].r#type = Some(1);
    l.contexts[0].r#type = Some(0);
    assert_eq!(check(&p), check(&reordered));
}

fn pair(left: u8, right: u8, shared: bool) -> Proposal {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let x = b.input(t, 0);
    let z = b.param(t, 0);
    let body = b.region(&[t], &[z]);
    let a = b.call(t, body, 0, &[x]);
    b.bind(a, [left; 32]);
    let c = if shared {
        a
    } else {
        let c = b.call(t, body, 0, &[x]);
        b.bind(c, [right; 32]);
        c
    };
    let sub = b.op("sub", t, 0, &[a, c]);
    let model = b.region(&[], &[sub]);
    b.learning(model, None);
    b.finish().unwrap()
}

#[test]
fn assignments_and_sharing_survive() {
    let cases = [
        pair(1, 2, false),
        pair(2, 1, false),
        pair(1, 1, false),
        pair(1, 1, true),
    ];
    let answers = cases.map(|p| check(&p).unwrap());
    assert!(answers[0].test_root.is_some());
    for (i, a) in answers.iter().enumerate() {
        assert_eq!(a.test_root, answers[0].test_root);
        for b in &answers[..i] {
            assert_ne!(b.test_form, a.test_form)
        }
    }
}

#[test]
fn unknown_derivative_is_not_zero() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let x = b.input(t, 0);
    let y = b.op("bitcast", t, 0, &[x]);
    let m = b.region(&[], &[y]);
    let p = b.param(t, 0);
    b.role(p, RoleKind::Objective, "");
    let objective = b.region(&[t], &[p]);
    b.learning(m, Some(objective));
    b.signal(SignalKind::Gradient, y, 0, t);
    let mut p = b.finish().unwrap();
    assert!(check(&p).unwrap_err().detail.contains("derivative"));
    p.nodes[1].operation = Some("stop_gradient".into());
    check(&p).unwrap();
}

#[test]
fn momentum_and_ordered_context_successors() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let step = b.scalar(U32, None);
    let w = b.weight(t, 3, 0);
    let model = b.region(&[], &[w]);
    let old = b.param(t, 0);
    let g = b.param(t, 1);
    let moment = b.param(t, 2);
    let n = b.param(step, 3);
    for p in [moment, n] {
        b.role(p, RoleKind::RuleState, "")
    }
    let next = b.op("add", t, 0, &[moment, g]);
    let new = b.op("sub", t, 0, &[old, next]);
    let one = b.op("const", step, 1, &[]);
    let count = b.op("add", step, 0, &[n, one]);
    let rule = b.region(&[t, t, t, step], &[new, next, count]);
    b.learning(model, None);
    let grad = b.signal(SignalKind::Local, w, 0, t);
    let slot = b.part(3, 0, PartGroup::Local);
    let m = b.context("moment", Scope::Rule, t);
    let k = b.context("step", Scope::Rule, step);
    b.update(rule, &[grad], &[slot], &[m, k], None);
    let p = b.finish().unwrap();
    check(&p).unwrap();
    for change in [
        |p: &mut Proposal| {
            p.regions[1].results.pop();
        },
        |p: &mut Proposal| p.regions[1].results.swap(1, 2),
        |p: &mut Proposal| {
            p.learning.as_mut().unwrap().contexts[1].scope = Some(Scope::Model as i32)
        },
        |p: &mut Proposal| p.nodes[3].role = None,
    ] {
        let mut bad = p.clone();
        change(&mut bad);
        assert!(check(&bad).is_err());
    }
}
#[test]
fn slow_target_reads_the_declared_version() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let w = b.weight(t, 1, 0);
    let target = b.weight(t, 2, 0);
    let m = b.region(&[], &[w, target]);
    let old = b.param(t, 0);
    let tap = b.param(t, 1);
    let sum = b.op("add", t, 0, &[old, tap]);
    let half = b.constant(t, "3f000000");
    let mean = b.op("mul", t, 0, &[sum, half]);
    let first = b.region(&[t, t], &[sum]);
    let second = b.region(&[t, t], &[mean]);
    b.learning(m, None);
    let sig = b.signal(SignalKind::Tap, w, 0, t);
    let online = b.part(1, 0, PartGroup::Local);
    let avg = b.part(2, 0, PartGroup::Average);
    let prior = b.update(first, &[sig], &[online], &[], None);
    b.update(second, &[sig], &[avg], &[], Some(prior));
    let mut p = b.finish().unwrap();
    let after = check(&p).unwrap();
    p.learning.as_mut().unwrap().updates[1].after = None;
    assert_ne!(after.test_form, check(&p).unwrap().test_form);
}

#[test]
fn ordered_pullback_assignments() {
    use proposal_harness::Design;
    let mut count = 0;
    for (swap, p) in [(false, pair(1, 2, false)), (true, pair(2, 1, false))] {
        let d = Design::build(&p).unwrap();
        let rows = d.root().graph.rows();
        let sub = &rows[rows[d.root().at].links[0]];
        let rules = sub
            .links
            .iter()
            .map(|&at| rows[at].derivative.unwrap())
            .collect::<Vec<_>>();
        for _x in -8..=8 {
            for g in -8..=8 {
                let contributions = rules.iter().zip([g, -g]).map(|(rule, cotangent)| {
                    if *rule == [1; 32] {
                        cotangent
                    } else {
                        assert_eq!(*rule, [2; 32]);
                        0
                    }
                });
                assert_eq!(contributions.sum::<i32>(), if swap { -g } else { g });
                count += 1;
            }
        }
    }
    assert_eq!(count, 578);
}

#[test]
fn a_gradient_cannot_skip_an_unsupported_forward_operation() {
    let mut p = pair(1, 2, false);
    let sub = p.nodes.iter().position(|n| n.operation() == "sub").unwrap();
    let mut output = p.nodes[sub].clone();
    output.operation = Some("bitcast".into());
    output.operands = vec![sub as u32];
    p.regions[1].results = vec![p.nodes.len() as u32];
    p.nodes.push(output);
    let mut obj = p.nodes[1].clone();
    obj.role = Some(mf_wire::record::Role {
        kind: Some(RoleKind::Objective as i32),
        ..Default::default()
    });
    p.regions.push(mf_wire::record::Region {
        parameters: vec![0],
        results: vec![p.nodes.len() as u32],
    });
    p.nodes.push(obj);
    let l = p.learning.as_mut().unwrap();
    l.objective = Some(2);
    l.signals.push(mf_wire::record::Signal {
        kind: Some(SignalKind::Gradient as i32),
        node: Some(0),
        port: Some(0),
        r#type: Some(0),
    });
    assert!(check(&p).unwrap_err().detail.contains("derivative"));
}

#[test]
fn nested_partition_and_closed_reads() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let w = b.weight(t, 7, 0);
    let child = b.region(&[], &[w]);
    let call = b.call(t, child, 0, &[]);
    let m = b.region(&[], &[call]);
    b.learning(m, None);
    b.signal(SignalKind::Tap, call, 0, t);
    assert_eq!(
        check(&b.clone().finish().unwrap()).unwrap_err().code,
        LEARNING
    );
    b.part(7, 0, PartGroup::Frozen);
    let mut p = b.finish().unwrap();
    check(&p).unwrap();
    p.nodes[0].setting = Some(23);
    assert_eq!(check(&p).unwrap_err().code, LEARNING);
}

#[test]
fn no_implicit_parameters() {
    let mut p = local();
    p.nodes[1].setting = Some(23);
    assert_eq!(check(&p).unwrap_err().code, LEARNING);
    for objective in [false, true] {
        let mut b = Builder::default();
        let t = b.tensor(F32, None, &[]);
        let w = b.weight(t, 7, 0);
        let m = b.region(&[], &[w]);
        let other = b.weight(t, 50, 0);
        let body = b.region(&[t], &[other]);
        b.learning(m, objective.then_some(body));
        let slot = b.part(
            7,
            0,
            if objective {
                PartGroup::Frozen
            } else {
                PartGroup::Local
            },
        );
        if !objective {
            b.update(body, &[], &[slot], &[], None);
        }
        assert_eq!(check(&b.finish().unwrap()).unwrap_err().code, LEARNING);
    }
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let w = b.op("weight", t, 7, &[]);
    let m = b.region(&[], &[w]);
    b.learning(m, None);
    b.signal(SignalKind::Tap, w, 0, t);
    assert_eq!(check(&b.finish().unwrap()).unwrap_err().code, LEARNING);
}

#[test]
fn state_only_in_rules() {
    for scope in [Scope::Model, Scope::Objective] {
        let mut b = Builder::default();
        let t = b.tensor(F32, None, &[]);
        let x = b.input(t, 0);
        let m = b.region(&[], &[x]);
        let state = b.param(t, u32::from(scope == Scope::Objective));
        b.role(state, RoleKind::RuleState, "");
        let one = b.constant(t, "3f800000");
        let add = b.op("add", t, 0, &[state, one]);
        if scope == Scope::Model {
            let m = b.region(&[t], &[x, add]);
            b.learning(m, None);
        } else {
            let o = b.region(&[t, t], &[add]);
            b.learning(m, Some(o));
        }
        b.signal(SignalKind::Tap, x, 0, t);
        b.context("rate", scope, t);
        assert_eq!(check(&b.finish().unwrap()).unwrap_err().code, LEARNING);
    }
}

#[test]
fn derivative_domains() {
    for (op, bits, ok) in [
        ("div", "80000000", false),
        ("div", "00000000", false),
        ("div", "bf800000", true),
        ("sqrt", "bf800000", false),
        ("sqrt", "00000000", false),
        ("sqrt", "3f800000", true),
    ] {
        let mut b = Builder::default();
        let t = b.tensor(F32, None, &[]);
        let x = b.input(t, 0);
        let c = b.constant(t, bits);
        let y = if op == "div" {
            b.op(op, t, 0, &[x, c])
        } else {
            b.op(op, t, 0, &[c])
        };
        let m = b.region(&[], &[y]);
        let p = b.param(t, 0);
        b.role(p, RoleKind::Objective, "");
        let o = b.region(&[t], &[p]);
        b.learning(m, Some(o));
        b.signal(SignalKind::Gradient, y, 0, t);
        assert_eq!(check(&b.finish().unwrap()).is_ok(), ok, "{op} {bits}");
    }
}

#[test]
fn only_live_gradient_ports() {
    for nested in [false, true] {
        for route in ["first", "stop", "both"] {
            let mut b = Builder::default();
            let t = b.tensor(F32, None, &[]);
            let x = b.input(t, 0);
            let a = if nested { b.param(t, 0) } else { x };
            let bad = b.op("bitcast", t, 0, &[a]);
            let (first, second) = if nested {
                let child = b.region(&[t], &[a, bad]);
                let pair = b.tuple(&[t, t]);
                let call = b.call(pair, child, 0, &[x]);
                (b.op("proj", t, 0, &[call]), b.op("proj", t, 1, &[call]))
            } else {
                (x, bad)
            };
            let m = b.region(&[], &[first, second]);
            let y = b.param(t, 0);
            let z = b.param(t, 1);
            let loss = if route == "first" {
                y
            } else {
                let v = if route == "stop" {
                    b.op("stop_gradient", t, 0, &[z])
                } else {
                    z
                };
                b.op("add", t, 0, &[y, v])
            };
            b.role(loss, RoleKind::Objective, "");
            let o = b.region(&[t, t], &[loss]);
            b.learning(m, Some(o));
            b.signal(SignalKind::Gradient, x, 0, t);
            assert_eq!(
                check(&b.finish().unwrap()).is_ok(),
                route != "both",
                "{nested} {route}"
            );
        }
    }
}

#[test]
fn tap_only_site_preserves_primal() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let x = b.input(t, 0);
    let y = b.op("square", t, 0, &[x]);
    let m = b.region(&[], &[x]);
    let primal = check(&b.clone().finish().unwrap()).unwrap();
    b.learning(m, None);
    b.signal(SignalKind::Tap, y, 0, t);
    let mut p = b.finish().unwrap();
    assert_eq!(p.regions[0].results, vec![0]);
    let tapped = check(&p).unwrap();
    assert_eq!(primal.test_root, tapped.test_root);
    p.nodes[1].operation = Some("neg".into());
    assert_ne!(check(&p).unwrap().test_form, tapped.test_form);
}
#[test]
fn learning_preserves_early_declarations() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let w = b.weight(t, 7, 0);
    let m = b.region(&[], &[w]);
    b.signal(SignalKind::Tap, w, 0, t);
    b.part(7, 0, PartGroup::Frozen);
    b.learning(m, None);
    let p = b.finish().unwrap();
    assert_eq!(p.learning.as_ref().unwrap().signals.len(), 1);
    check(&p).unwrap();
}

#[test]
fn shared_rule_and_independent_writer_check() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let w = b.weight(t, 7, 0);
    let m = b.region(&[], &[w]);
    let mut x = b.param(t, 0);
    for _ in 0..128 {
        x = b.op("neg", t, 0, &[x]);
    }
    let rule = b.region(&[t], &[x]);
    b.learning(m, None);
    let slot = b.part(7, 0, PartGroup::Local);
    let first = b.update(rule, &[], &[slot], &[], None);
    let second = b.update(rule, &[], &[slot], &[], None);
    assert_eq!(
        check(&b.clone().finish().unwrap()).unwrap_err().code,
        LEARNING
    );
    for i in second..255 {
        b.update(rule, &[], &[slot], &[], Some(i));
    }
    let mut p = b.finish().unwrap();
    p.learning.as_mut().unwrap().updates[1].after = Some(first);
    let d = proposal_harness::Design::build(&p).unwrap();
    use mf_air::learning::{Body, Group, Learning, Update};
    let body = |idx| Body {
        graph: &d.parts[&idx].graph,
        root: d.parts[&idx].at,
    };
    let l = Learning {
        model: body(0),
        objective: None,
        signals: vec![],
        contexts: vec![],
        parts: vec![((7, 0), Group::Local)],
        updates: (0usize..256)
            .map(|i| Update {
                body: body(1),
                writes: vec![0],
                signals: vec![],
                contexts: vec![],
                after: i.checked_sub(1),
            })
            .collect(),
    };
    let text = l.check().unwrap();
    assert_eq!(text.matches("name: \"neg\"").count(), 128);
    assert!(text.len() < mf_wire::MAX_BYTES);
}

#[test]
fn child_taps_need_a_call_path() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let outer = b.param(t, 0);
    let mut results = vec![outer];
    let mut sites = vec![];
    for slot in [1, 2] {
        let param = b.param(t, 0);
        let square = b.op("square", t, 0, &[param]);
        sites.push(square);
        let child = b.region(&[t], &[square]);
        let x = b.input(t, slot);
        results.push(b.call(t, child, slot, &[x]));
    }
    let m = b.region(&[t], &results);
    b.learning(m, None);
    for site in sites {
        let mut draft = b.clone();
        draft.signal(SignalKind::Tap, site, 0, t);
        let err = check(&draft.finish().unwrap()).unwrap_err();
        assert_eq!(err.code, LEARNING);
        assert!(err.detail.contains("call path"), "{err:?}");
    }
    b.signal(SignalKind::Tap, results[1], 0, t);
    check(&b.finish().unwrap()).unwrap();
}

#[test]
fn rule_state_is_lexically_bound() {
    for variant in ["plain", "shared", "separate"] {
        let mut b = Builder::default();
        let t = b.tensor(F32, None, &[]);
        let w = b.weight(t, 7, 0);
        let m = b.region(&[], &[w]);
        let prior = b.param(t, 0);
        let state = b.param(t, 1);
        b.role(state, RoleKind::RuleState, "");
        let inner = if variant == "shared" {
            state
        } else {
            b.param(t, 1)
        };
        if variant == "separate" {
            b.role(inner, RoleKind::RuleState, "");
        }
        let child = b.region(&[t, t], &[inner]);
        let output = b.call(t, child, 0, &[state, prior]);
        let rule = b.region(&[t, t], &[output, state]);
        b.learning(m, None);
        let slot = b.part(7, 0, PartGroup::Local);
        let ctx = b.context("moment", Scope::Rule, t);
        b.update(rule, &[], &[slot], &[ctx], None);
        assert_eq!(
            check(&b.finish().unwrap()).is_ok(),
            variant == "plain",
            "{variant}"
        );
    }
}

#[test]
fn nested_projection_paths() {
    for route in ["local", "call", "formal", "objective"] {
        for live in [true, false] {
            let mut b = Builder::default();
            let t = b.tensor(F32, None, &[]);
            let pair = b.tuple(&[t, t]);
            let nested = b.tuple(&[pair, t]);
            let x = b.input(t, 0);
            let a = if route == "call" { b.param(t, 0) } else { x };
            let bad = b.op("bitcast", t, 0, &[a]);
            let fields = if live { [a, bad] } else { [bad, a] };
            let inner = b.op("tuple", pair, 0, &fields);
            let mut value = if route == "call" {
                let child = b.region(&[t], &[inner, a]);
                b.call(nested, child, 0, &[x])
            } else {
                b.op("tuple", nested, 0, &[inner, a])
            };
            let tuple = value;
            if route == "formal" || route == "objective" {
                value = b.param(nested, 0);
            }
            let first = b.op("proj", pair, 0, &[value]);
            let y = b.op("proj", t, 1, &[first]);
            let (model, objective) = if route == "objective" {
                let model = b.region(&[], &[tuple]);
                b.role(y, RoleKind::Objective, "");
                (model, b.region(&[nested], &[y]))
            } else {
                let output = if route == "formal" {
                    let child = b.region(&[nested], &[y]);
                    b.call(t, child, 0, &[tuple])
                } else {
                    y
                };
                let model = b.region(&[], &[output]);
                let loss = b.param(t, 0);
                b.role(loss, RoleKind::Objective, "");
                (model, b.region(&[t], &[loss]))
            };
            b.learning(model, Some(objective));
            b.signal(SignalKind::Gradient, x, 0, t);
            let answer = check(&b.finish().unwrap());
            if live {
                assert_eq!(answer.unwrap_err().code, LEARNING, "{route}");
            } else {
                answer.unwrap_or_else(|e| panic!("{route}: {e:?}"));
            }
        }
    }
}

#[test]
fn a_child_formal_cannot_be_appended_to_a_closed_model() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let formal = b.param(t, 0);
    let child = b.region(&[t], &[formal]);
    let x = b.input(t, 0);
    let y = b.call(t, child, 1, &[x]);
    let m = b.region(&[], &[y]);
    b.learning(m, None);
    b.signal(SignalKind::Tap, formal, 0, t);
    let err = check(&b.finish().unwrap()).unwrap_err();
    assert_eq!(err.code, LEARNING);
    assert!(err.detail.contains("call path"), "{err:?}");
}

#[test]
fn literal_scan_follows_exact_carry_history() {
    for (steps, swapped, history, ok) in [
        (Some(0), false, false, true),
        (Some(0), false, true, true),
        (Some(1), false, false, false),
        (Some(1), false, true, true),
        (Some(2), false, false, false),
        (Some(2), false, true, false),
        (Some(0), true, false, false),
        (Some(0), true, true, true),
        (Some(1), true, false, true),
        (Some(1), true, true, false),
        (Some(2), true, false, true),
        (Some(2), true, true, false),
        (None, false, true, false),
        (None, true, false, false),
    ] {
        for reverse in [false, true] {
            let mut b = Builder::default();
            let n = match steps {
                Some(k) => b.literal(k),
                None => b.variable("T"),
            };
            let t = b.tensor(F32, None, &[]);
            let seq = b.tensor(F32, None, &[n]);
            let x = b.input(t, 0);
            let xs = b.input(seq, 1);
            let init = if swapped {
                b.op("bitcast", t, 0, &[x])
            } else {
                x
            };
            let p = b.param(t, 0);
            let q = b.param(t, 1);
            let yields = if swapped {
                [q, p]
            } else {
                [b.op("bitcast", t, 0, &[p]), b.op("add", t, 0, &[p, q])]
            };
            let body = b.region(&[t, t], &yields);
            let pair = b.tuple(&[t, seq]);
            let scan = b.scan(pair, body, n, 0, reverse, 1, &[init, xs]);
            let ty = if history { seq } else { t };
            let out = b.op("proj", ty, u32::from(history), &[scan]);
            let model = b.region(&[], &[out]);
            let loss = b.param(ty, 0);
            b.role(loss, RoleKind::Objective, "");
            let objective = b.region(&[ty], &[loss]);
            b.learning(model, Some(objective));
            b.signal(SignalKind::Gradient, x, 0, t);
            let answer = check(&b.finish().unwrap());
            if ok {
                answer.unwrap_or_else(|e| {
                    panic!("{steps:?} swap={swapped} history={history}: {e:?}")
                });
            } else {
                assert!(answer.unwrap_err().detail.contains("derivative"));
            }
        }
    }
}

#[test]
fn scan_carry_parity_keeps_initial_occurrences() {
    for steps in [1, 2, 3, 4, 1_000_000_000, 1_000_000_001] {
        let mut b = Builder::default();
        let n = b.literal(steps);
        let t = b.tensor(F32, None, &[]);
        let seq = b.tensor(F32, None, &[n]);
        let x = b.input(t, 0);
        let bad = b.op("bitcast", t, 0, &[x]);
        let xs = b.input(seq, 1);
        let p = b.param(t, 0);
        let q = b.param(t, 1);
        let body = b.region(&[t, t, t], &[q, p]);
        let pair = b.tuple(&[t, t]);
        let scan = b.scan(pair, body, n, 0, false, 2, &[bad, x, xs]);
        let y = b.op("proj", t, 0, &[scan]);
        let m = b.region(&[], &[y]);
        let loss = b.param(t, 0);
        b.role(loss, RoleKind::Objective, "");
        let o = b.region(&[t], &[loss]);
        b.learning(m, Some(o));
        b.signal(SignalKind::Gradient, x, 0, t);
        assert_eq!(
            check(&b.finish().unwrap()).is_ok(),
            steps % 2 == 1,
            "{steps}"
        );
    }
}

#[test]
fn tap_can_share_closed_operands_with_a_child() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let x = b.input(t, 0);
    let c = b.constant(t, "3f800000");
    let p = b.param(t, 0);
    let sum = b.op("add", t, 0, &[p, c]);
    let body = b.region(&[t], &[sum]);
    let call = b.call(t, body, 0, &[x]);
    let model = b.region(&[], &[call]);
    let primal = check(&b.clone().finish().unwrap()).unwrap();
    let extra = b.op("add", t, 0, &[x, c]);
    b.learning(model, None);
    b.signal(SignalKind::Tap, extra, 0, t);
    let tapped = check(&b.clone().finish().unwrap()).unwrap();
    assert_eq!(tapped.test_root, primal.test_root);
    assert_ne!(tapped.test_form, primal.test_form);
    b.signal(SignalKind::Tap, sum, 0, t);
    assert!(
        check(&b.finish().unwrap())
            .unwrap_err()
            .detail
            .contains("call path")
    );
}

fn gradient_of_first_carry(
    mut b: Builder,
    loop_site: Port,
    input: Port,
    t: Ty,
    original: bool,
) -> Result<mf_wire::record::ProposalAnswer, proposal_harness::Refusal> {
    let y = b.op("proj", t, 0, &[loop_site]);
    let model = b.region(&[], &[y]);
    let loss = b.param(t, 0);
    b.role(loss, RoleKind::Objective, "");
    let objective = b.region(&[t], &[loss]);
    b.learning(model, Some(objective));
    b.signal(SignalKind::Gradient, input, 0, t);
    let mut proposal = b.finish().unwrap();
    if original {
        // The original encoding has no control metadata.
        let node = proposal
            .nodes
            .iter_mut()
            .find(|n| matches!(n.operation(), "scan" | "while"))
            .unwrap();
        node.flow = None;
    }
    check(&proposal)
}

#[test]
fn both_scan_signatures_follow_the_same_carries() {
    for original in [false, true] {
        for steps in [Some(0), Some(1), Some(2), Some(3), None] {
            for bad_slot in [0, 1] {
                let mut b = Builder::default();
                let one = b.literal(1);
                let n = match steps {
                    Some(k) => b.literal(k),
                    None => b.variable("T"),
                };
                let t = b.tensor(F32, None, &[one]);
                let seq = if original {
                    b.tensor(F32, None, &[n])
                } else {
                    b.tensor(F32, None, &[n, one])
                };
                let x = b.input(t, 0);
                let xs = b.input(seq, 1);
                let mut args = [x, x, xs];
                args[bad_slot] = b.op("bitcast", t, 0, &[x]);
                let p = b.param(t, 0);
                let q = b.param(t, 1);
                let body = b.region(&[t, t, t], &[q, p]);
                let pair = if original {
                    let marker = b.literal(u32::MAX);
                    b.tensor(F32, None, &[marker])
                } else {
                    b.tuple(&[t, t])
                };
                let scan = b.scan(pair, body, n, 0, false, 2, &args);
                let answer = gradient_of_first_carry(b, scan, x, t, original);
                // Swapping the two carries selects initial slot T modulo 2.
                if steps.is_none_or(|k| k as usize % 2 == bad_slot) {
                    let e = answer.expect_err(&format!("{original} {steps:?} {bad_slot}"));
                    assert_eq!(e.code, LEARNING, "{e:?}");
                    assert!(e.detail.contains("derivative"), "{e:?}");
                } else {
                    answer.unwrap();
                }
            }
        }
    }
}

#[test]
fn both_while_signatures_include_initial_and_prior_carries() {
    for original in [false, true] {
        // The third input reaches the first output only after two iterations.
        for bad_slot in [None, Some(0), Some(1), Some(2)] {
            let mut b = Builder::default();
            let one = b.literal(1);
            // A scalar test needs scalar operands. The original form has f32[1].
            let t = b.tensor(F32, None, &[one][..usize::from(original)]);
            let x = b.input(t, 0);
            let mut args = [x, x, x];
            if let Some(i) = bad_slot {
                args[i] = b.op("bitcast", t, 0, &[x]);
            }
            let pred_ty = if original { t } else { b.scalar(Bool, None) };
            let a = b.param(t, 0);
            let c = b.param(t, 1);
            let pred = b.op("lt", pred_ty, 0, &[a, c]);
            let test = b.region(&[t, t, t], &[pred]);
            let p = b.param(t, 0);
            let q = b.param(t, 1);
            let r = b.param(t, 2);
            let body = b.region(&[t, t, t], &[q, r, p]);
            let pair = if original {
                let marker = b.literal(u32::MAX);
                b.tensor(F32, None, &[marker])
            } else {
                b.tuple(&[t, t, t])
            };
            let site = b.repeat(pair, test, body, 8, 3, &args);
            let answer = gradient_of_first_carry(b, site, x, t, original);
            if bad_slot.is_some() {
                let e = answer.expect_err(&format!("{original} {bad_slot:?}"));
                assert_eq!(e.code, LEARNING, "{e:?}");
                assert!(e.detail.contains("derivative"), "{e:?}");
            } else {
                answer.unwrap();
            }
        }
    }
}

#[test]
fn closed_child_site_is_distinct_from_a_model_use() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let c = b.constant(t, "3f800000");
    let site = b.op("square", t, 0, &[c]);
    let child = b.region(&[], &[site]);
    let call = b.call(t, child, 0, &[]);
    let model = b.region(&[], &[call]);
    b.learning(model, None);
    let mut indirect = b.clone();
    let outer = indirect.op("neg", t, 0, &[site]);
    indirect.signal(SignalKind::Tap, outer, 0, t);
    check(&indirect.finish().unwrap()).unwrap();
    b.signal(SignalKind::Tap, site, 0, t);
    let e = check(&b.finish().unwrap()).unwrap_err();
    assert_eq!(e.code, LEARNING);
    assert!(e.detail.contains("call path"), "{e:?}");
}

#[test]
fn tap_follows_the_declared_call_across_construction_orders() {
    let make = |reverse: bool, selected: usize| {
        let mut b = Builder::default();
        let t = b.tensor(F32, None, &[]);
        let x = b.input(t, 0);
        let p = b.param(t, 0);
        let body = b.region(&[t], &[p]);
        let mut calls = [(); 2].map(|_| b.call(t, body, 0, &[x]));
        if reverse {
            calls.reverse();
        }
        let difference = b.op("sub", t, 0, &calls);
        let model = b.region(&[], &[difference]);
        b.learning(model, None);
        b.signal(SignalKind::Tap, calls[selected], 0, t);
        b.finish().unwrap()
    };
    let second = make(false, 1);
    let reordered = make(true, 1);
    assert_ne!(second.learning, reordered.learning);
    let answer = check(&second).unwrap();
    assert_eq!(answer, check(&reordered).unwrap());
    let first = check(&make(false, 0)).unwrap();
    assert_eq!(answer.test_root, first.test_root);
    assert_ne!(answer.test_form, first.test_form);
}

#[test]
fn signal_kinds_follow_the_declared_learning_order() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let x = b.input(t, 0);
    let model = b.region(&[], &[x]);
    let loss = b.param(t, 0);
    b.role(loss, RoleKind::Objective, "");
    let objective = b.region(&[t], &[loss]);
    b.learning(model, Some(objective));
    use SignalKind::{Gradient, Local, Perturb, Tap};
    for kind in [Gradient, Tap, Tap, Perturb, Local, SignalKind::None] {
        b.signal(kind, x, 0, t);
    }
    let p = b.finish().unwrap();
    check(&p).unwrap();
    for i in [0, 2, 3, 4] {
        let mut bad = p.clone();
        bad.learning.as_mut().unwrap().signals.swap(i, i + 1);
        assert_eq!(check(&bad).unwrap_err().code, LEARNING);
    }
}

#[test]
fn rule_inputs_keep_signal_kinds_in_order_before_rule_state() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let step = b.scalar(U32, None);
    let weight = b.weight(t, 7, 0);
    let model = b.region(&[], &[weight]);
    let tap = b.param(t, 1);
    let local = b.param(t, 2);
    let state = b.param(step, 3);
    b.role(state, RoleKind::RuleState, "");
    let update = b.op("add", t, 0, &[tap, local]);
    let rule = b.region(&[t, t, t, step], &[update, state]);
    b.learning(model, None);
    let a = b.signal(SignalKind::Tap, weight, 0, t);
    let b_signal = b.signal(SignalKind::Local, weight, 0, t);
    let part = b.part(7, 0, PartGroup::Local);
    let counter = b.context("step", Scope::Rule, step);
    b.update(rule, &[a, b_signal], &[part], &[counter], None);
    let mut p = b.finish().unwrap();
    check(&p).unwrap();
    p.learning.as_mut().unwrap().updates[0].signals.reverse();
    assert_eq!(check(&p).unwrap_err().code, LEARNING);
}

#[test]
fn unencodable_tap_only_site_refuses_learning_but_keeps_the_primal() {
    let mut b = Builder::default();
    let t = b.tensor(F32, None, &[]);
    let x = b.input(t, 0);
    let model = b.region(&[], &[x]);
    let primal = check(&b.clone().finish().unwrap())
        .unwrap()
        .test_root
        .unwrap();
    let flag = b.scalar(Bool, None);
    let extra = b.op("const", flag, 1, &[]);
    b.learning(model, None);
    b.signal(SignalKind::Tap, extra, 0, flag);
    let proposal = b.finish().unwrap();
    let design = proposal_harness::Design::build(&proposal).unwrap();
    let part = design.root();
    assert_eq!(
        part.graph.ordered(part.at).unwrap().as_bytes(),
        primal.as_slice()
    );
    let error = check(&proposal).unwrap_err();
    assert_eq!(error.code, LEARNING);
    assert!(error.detail.contains("unsupported") && error.detail.contains("tap-only"));
}

#[test]
fn the_contract_of_a_slot_enters_no_learning_digest() {
    type Tag = fn(&mut Builder, Port);
    // One slot in the model, one in a body that it calls and one in the rule.
    let send = |tags: [Tag; 3]| {
        let mut b = Builder::default();
        let n = b.literal(3);
        let t = b.tensor(F32, None, &[n]);
        let square = |b: &mut Builder, x: Port, tag: Tag| {
            let y = b.op("square", t, 0, &[x]);
            tag(b, y);
            y
        };
        let p = b.param(t, 0);
        let y = square(&mut b, p, tags[0]);
        let part = b.region(&[t], &[y]);
        let (x, w) = (b.input(t, 0), b.weight(t, 7, 0));
        let y = square(&mut b, x, tags[1]);
        let z = b.call(t, part, 0, &[y]);
        let model = b.region(&[], &[z, w]);
        let p = b.param(t, 1);
        let y = square(&mut b, p, tags[2]);
        let rule = b.region(&[t, t], &[y]);
        b.learning(model, None);
        let signal = b.signal(SignalKind::Tap, x, 0, t);
        let slot = b.part(7, 0, PartGroup::Local);
        b.update(rule, &[signal], &[slot], &[], None);
        check(&b.finish().unwrap()).unwrap().test_form
    };
    let forward: Tag = |b, y| {
        b.slot(y, "memory", FlowClass::Tokenwise);
        b.writes(y, 0, 0, Direction::Forward);
    };
    let backward: Tag = |b, y| {
        b.slot(y, "memory", FlowClass::Tokenwise);
        b.writes(y, 0, 0, Direction::Backward);
    };
    let wide: Tag = |b, y| b.slot(y, "memory", FlowClass::Global);
    let other: Tag = |b, y| b.slot(y, "state", FlowClass::Tokenwise);
    let first = send([forward; 3]);
    for place in 0..3 {
        for (tag, same) in [(backward, true), (wide, true), (other, false)] {
            let mut tags = [forward; 3];
            tags[place] = tag;
            assert_eq!(send(tags) == first, same, "slot {place}");
        }
    }
}

#[test]
fn sdk_and_air_agree_on_nested_model_positions() {
    use mf_air::learning::{Body, Learning, Mode, Signal};
    use std::collections::BTreeMap;

    let positions = |reverse: bool, copy: bool, explicit: bool, slots: bool| {
        let mut b = Builder::default();
        let t = b.tensor(F32, None, &[]);
        let mut labels = BTreeMap::new();
        let mut identity = |b: &mut Builder, value: bool| {
            let p = b.param(t, 0);
            if value {
                b.role(p, RoleKind::Value, "");
            }
            labels.insert(p.0, "formal");
            if !slots {
                return b.region(&[t], &[p]);
            }
            // Two copies may differ in the contract of a slot alone.
            let y = b.op("square", t, 0, &[p]);
            let class = [FlowClass::Tokenwise, FlowClass::Global][value as usize];
            b.slot(y, "memory", class);
            labels.insert(y.0, "part");
            b.region(&[t], &[y])
        };
        let first = identity(&mut b, false);
        let second = if copy {
            identity(&mut b, explicit)
        } else {
            first
        };
        let p = b.param(t, 0);
        let inside = b.call(t, first, 0, &[p]);
        let nested = b.region(&[t], &[inside]);
        let x = b.input(t, 0);
        let mut bodies = [first, second];
        if reverse {
            bodies.reverse();
        }
        let mut calls = bodies.map(|r| b.call(t, r, 0, &[x]));
        if reverse {
            calls.reverse();
        }
        let out = b.call(t, nested, 0, &[calls[0]]);
        let model = b.region(&[], &[out, calls[1]]);
        // A graph with a slot has no root digest, which a site outside needs.
        let extra = if slots {
            calls[1]
        } else {
            b.op("sub", t, 0, &[calls[1], x])
        };
        b.learning(model, None);
        b.signal(SignalKind::Tap, extra, 0, t);
        for (port, label) in [
            (p, "inner input"),
            (inside, "inner call"),
            (x, "shared"),
            (calls[0], "first"),
            (extra, "tap"),
            (calls[1], "second"),
            (out, "output"),
        ] {
            labels.insert(port.0, label);
        }
        for (&node, &label) in &labels {
            b.annotate(Port(node), label, "", "");
        }
        let sdk: BTreeMap<_, _> = b
            .annotations()
            .into_iter()
            .map(|(pos, a)| (pos, a.name.clone()))
            .collect();
        let proposal = b.clone().finish().unwrap();
        check(&proposal).unwrap();
        let design = proposal_harness::Design::build(&proposal).unwrap();
        let part = design.root();
        let site = part.nodes[&proposal.learning.as_ref().unwrap().signals[0].node()];
        let ty = mf_air::Type::f32([]);
        let record = Learning {
            model: Body {
                graph: &part.graph,
                root: part.at,
            },
            objective: None,
            signals: vec![Signal {
                mode: Mode::Tap,
                site,
                port: 0,
                ty: &ty,
            }],
            parts: vec![],
            contexts: vec![],
            updates: vec![],
        };
        // Every submitted node is labelled and live, so proposal node numbers
        // are the builder handles. Use them only to look up the source label.
        let mut air = BTreeMap::new();
        record
            .check_with_model_positions(|row, (region, local, port)| {
                air.insert(row, (region as u32, local as u32, port as u32));
            })
            .unwrap();
        assert_eq!(air.len(), part.nodes.len());
        for (&node, &row) in &part.nodes {
            assert_eq!(sdk[&air[&row]], labels[&node]);
        }
        assert_eq!(sdk.len(), 8);
        sdk
    };
    for slots in [false, true] {
        let baseline = positions(false, false, false, slots);
        for (reverse, copy) in [(true, false), (false, true), (true, true)] {
            assert_eq!(positions(reverse, copy, false, slots), baseline);
            if copy {
                assert_eq!(positions(reverse, copy, true, slots), baseline);
            }
        }
    }
}

#[test]
fn tap_only_roll_remains_in_the_proposal() {
    for open in [false, true] {
        let mut b = Builder::default();
        let n = if open { b.variable("T") } else { b.literal(3) };
        let ty = b.tensor(F32, None, &[n]);
        let x = b.input(ty, 0);
        let m = b.region(&[], &[x]);
        let primal = check(&b.clone().finish().unwrap()).unwrap();
        let y = b.op("roll", ty, 256, &[x]);
        b.learning(m, None);
        b.signal(SignalKind::Tap, y, 0, ty);
        let proposal = b.finish().unwrap();
        assert_eq!(proposal.nodes.len(), 2);
        if open {
            // The independent /2 primal cannot bind a tap-only fault (3510).
            assert!(
                check(&proposal)
                    .unwrap_err()
                    .detail
                    .contains("terminal dependency")
            );
        } else {
            let reply = check(&proposal).unwrap();
            assert_eq!(reply.test_root, primal.test_root);
            assert_ne!(reply.test_form, primal.test_form);
        }
    }
}

/// A model, an objective and an update that each use a node that can fail.
struct Scopes {
    b: Builder,
    ty: Ty,
    step: Ty,
    /// A roll of the model, a roll of the objective and a sum of the update.
    model: Port,
    objective: Port,
    update: Port,
    /// Only a signal reads this node of the model.
    tap: Port,
}
fn scopes() -> Scopes {
    let mut b = Builder::default();
    let n = b.variable("T");
    let ty = b.tensor(F32, None, &[n]);
    let step = b.scalar(U32, None);
    let w = b.weight(ty, 3, 0);
    let model = b.op("roll", ty, 256, &[w]);
    let x = b.input(ty, 0);
    let tap = b.op("neg", ty, 0, &[x]);
    let main = b.region(&[], &[model]);
    let y = b.param(ty, 0);
    let objective = b.op("roll", ty, 256, &[y]);
    let loss = b.region(&[ty], &[objective]);
    let (old, g, k) = (b.param(ty, 0), b.param(ty, 1), b.param(step, 2));
    b.role(k, RoleKind::RuleState, "");
    let new = b.op("sub", ty, 0, &[old, g]);
    let one = b.op("const", step, 1, &[]);
    let update = b.op("add", step, 0, &[k, one]);
    let rule = b.region(&[ty, ty, step], &[new, update]);
    b.learning(main, Some(loss));
    let signal = b.signal(SignalKind::Tap, tap, 0, ty);
    let slot = b.part(3, 0, PartGroup::Local);
    let count = b.context("step", Scope::Rule, step);
    b.update(rule, &[signal], &[slot], &[count], None);
    Scopes {
        b,
        ty,
        step,
        model,
        objective,
        update,
        tap,
    }
}

/// An unread node may read any node in use, also one that can fail, whichever
/// root of the design uses it. The answer stays the same.
#[test]
fn an_unread_node_reads_every_root_of_a_design() {
    let alone = check(&scopes().b.finish().unwrap()).unwrap();
    let missing = "return the terminal dependency of each mandatory effect";
    type Add<'a> = &'a dyn Fn(&mut Scopes);
    let cases: [(&str, Option<&str>, Add); 15] = [
        ("the model", None, &|s| {
            s.b.op("neg", s.ty, 0, &[s.model]);
        }),
        ("the objective", None, &|s| {
            s.b.op("neg", s.ty, 0, &[s.objective]);
        }),
        ("the update", None, &|s| {
            let flag = s.b.scalar(Bool, None);
            s.b.op("lt", flag, 0, &[s.update, s.update]);
        }),
        ("a signal", None, &|s| {
            s.b.op("neg", s.ty, 0, &[s.tap]);
        }),
        ("the objective, twice in a row", None, &|s| {
            let y = s.b.op("neg", s.ty, 0, &[s.objective]);
            s.b.op("neg", s.ty, 0, &[y]);
        }),
        ("the update and an unread literal", None, &|s| {
            let one = s.b.op("const", s.step, 7, &[]);
            let flag = s.b.scalar(Bool, None);
            s.b.op("lt", flag, 0, &[one, s.update]);
        }),
        ("the model and the objective", None, &|s| {
            let y = s.b.op("add", s.ty, 0, &[s.model, s.objective]);
            s.b.op("neg", s.ty, 0, &[y]);
        }),
        ("through a call", None, &|s| {
            let p = s.b.param(s.ty, 0);
            let y = s.b.op("neg", s.ty, 0, &[p]);
            let body = s.b.region(&[s.ty], &[y]);
            s.b.call(s.ty, body, 0, &[s.objective]);
        }),
        ("a fault on the objective", Some(missing), &|s| {
            s.b.op("roll", s.ty, 256, &[s.objective]);
        }),
        ("a fault on the update", Some(missing), &|s| {
            s.b.op("add", s.step, 0, &[s.update, s.update]);
        }),
        ("a fault behind two roots", Some(missing), &|s| {
            let y = s.b.op("add", s.ty, 0, &[s.model, s.objective]);
            s.b.op("roll", s.ty, 256, &[y]);
        }),
        ("a fault in a call", Some(missing), &|s| {
            let p = s.b.param(s.ty, 0);
            let y = s.b.op("roll", s.ty, 256, &[p]);
            let body = s.b.region(&[s.ty], &[y]);
            s.b.call(s.ty, body, 0, &[s.objective]);
        }),
        ("an open region on two roots", Some("region"), &|s| {
            let p = s.b.param(s.ty, 0);
            let y = s.b.op("add", s.ty, 0, &[p, s.model]);
            let y = s.b.op("add", s.ty, 0, &[y, s.objective]);
            let body = s.b.region(&[s.ty], &[y]);
            s.b.call(s.ty, body, 0, &[s.update]);
        }),
        ("a wrong type", Some("match operand types"), &|s| {
            let flat = s.b.tensor(F32, None, &[]);
            s.b.op("neg", flat, 0, &[s.objective]);
        }),
        (
            "a wrong type behind two roots",
            Some("match operand types"),
            &|s| {
                let flat = s.b.tensor(F32, None, &[]);
                s.b.op("add", flat, 0, &[s.model, s.objective]);
            },
        ),
    ];
    let mut wrong = vec![];
    for (name, refusal, add) in cases {
        let mut s = scopes();
        // The SDK refuses some of these itself, so add the new entries by hand.
        let mut p = s.b.clone().finish().unwrap();
        let (nodes, regions, types) = (p.nodes.len(), p.regions.len(), p.types.len());
        assert_eq!(s.b.inspect().nodes.len(), nodes);
        add(&mut s);
        p.nodes.extend_from_slice(&s.b.inspect().nodes[nodes..]);
        p.types.extend_from_slice(&s.b.inspect().types[types..]);
        p.regions
            .extend_from_slice(&s.b.inspect().regions[regions..]);
        let answer = check(&p);
        let right = match (&answer, refusal) {
            (Ok(a), None) => *a == alone,
            (Err(e), Some(why)) => e.code == GRAPH && e.detail.contains(why),
            _ => false,
        };
        if !right {
            wrong.push(format!("{name}: {answer:?}"))
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
