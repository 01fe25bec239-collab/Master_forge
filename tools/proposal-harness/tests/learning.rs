use ElementType::*;
use mf_sdk::air::sdk::*;
use mf_wire::record::Proposal;
use proposal_harness::{LEARNING, check};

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
