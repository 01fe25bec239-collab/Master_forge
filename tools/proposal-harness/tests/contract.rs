use mf_client::builder::*;
#[test]
fn same_calls() {
    let mut b = Builder::default();
    for command in [
        r#"["variable","T"]"#,
        r#"["tensor","f32",null,["0"]]"#,
        r#"["input","0","0"]"#,
        r#"["input","0","1"]"#,
        r#"["op","add","0","0",["0","1"]]"#,
        r#"["region",[],["2"]]"#,
    ] {
        b.apply_json(command).unwrap();
    }
    let p = b.finish().unwrap();
    let root = proposal_harness::check(&p).unwrap().test_root.unwrap();
    assert_eq!(
        blake3::Hash::from_bytes(root.try_into().unwrap())
            .to_hex()
            .as_str(),
        "41d7325edb042d6981b035e69cf0ef42e903ae7e7708ef6103c60a9c30592c52"
    );
}
#[test]
fn exact_arguments() {
    let mut b = Builder::default();
    for bad in [
        r#"["literal",true]"#,
        r#"["literal",1]"#,
        r#"["literal","-1"]"#,
        r#"["literal","01"]"#,
        r#"["literal","4294967296"]"#,
        r#"["literal","0","1"]"#,
        r#"["tensor","bad",null,[]]"#,
    ] {
        assert!(b.apply_json(bad).is_err(), "{bad}");
    }
    assert_eq!(b.literal(1), Dim(0));
}

#[test]
fn diagnoses_before_submission() {
    let mut b = Builder::default();
    let d = b.literal(2);
    let ty = b.tensor(ElementType::F32, None, &[d]);
    assert!(b.apply_json(r#"["guard","0",0]"#).is_err());
    assert!(
        b.apply_json(r#"["guard","0","5"]"#)
            .unwrap_err()
            .contains("guard declaration")
    );
    assert!(b.finish().is_err());
    let mut b = Builder::default();
    assert!(
        b.apply_json(r#"["implementation","99"]"#)
            .unwrap_err()
            .contains("implementation resolution")
    );
    assert_eq!(ty, Ty(0));
}

#[test]
fn only_reachable_entries_are_submitted() {
    let build = |scratch: bool| {
        let mut b = Builder::default();
        if scratch {
            let unused = b.literal(999);
            let scratch = b.tensor(ElementType::F64, None, &[unused]);
            let dead = b.input(scratch, 7);
            b.region(&[], &[dead]);
            b.tensor(ElementType::F16, None, &[unused]);
        }
        let used = b.literal(2);
        let ty = b.tensor(ElementType::F32, None, &[used]);
        let x = b.input(ty, 0);
        b.region(&[], &[x]);
        b.finish().unwrap()
    };
    // The unread node goes along with its type, for the registry to judge. The
    // old region and the type without a node stay behind.
    let (p, alone) = (build(true), build(false));
    assert_eq!((p.nodes.len(), p.types.len(), p.regions.len()), (2, 2, 1));
    assert_eq!(alone.types.len(), 1);
    assert_eq!(
        proposal_harness::check(&p).unwrap(),
        proposal_harness::check(&alone).unwrap()
    );
}

/// The SDK sends a node that nobody reads. The registry drops it only if it is
/// well formed and cannot fail, and the design keeps its answer.
#[test]
fn an_unread_node_is_judged_by_the_registry() {
    type Add<'a> = &'a dyn Fn(&mut Builder, Port, Ty, Ty);
    let start = || {
        let mut b = Builder::default();
        let n = b.literal(2);
        let t = b.tensor(ElementType::F32, None, &[n]);
        let scalar = b.tensor(ElementType::F32, None, &[]);
        let x = b.input(t, 0);
        b.region(&[], &[x]);
        (b, x, t, scalar)
    };
    let alone = proposal_harness::check(&start().0.finish().unwrap()).unwrap();
    assert!(alone.test_root.is_some());
    let cases: [(&str, Option<&str>, Add); 7] = [
        ("a sign change", None, &|b, x, t, _| {
            b.op("neg", t, 0, &[x]);
        }),
        ("two in a row", None, &|b, x, t, _| {
            let y = b.op("neg", t, 0, &[x]);
            b.op("neg", t, 0, &[y]);
        }),
        ("a call", None, &|b, x, t, _| {
            let p = b.param(t, 0);
            let body = b.region(&[t], &[p]);
            b.call(t, body, 0, &[x]);
            b.region(&[], &[x]);
        }),
        (
            "another shape",
            Some("match operand types"),
            &|b, x, _, s| {
                b.op("neg", s, 0, &[x]);
            },
        ),
        (
            "read by an unread node",
            Some("match operand types"),
            &|b, x, _, s| {
                let y = b.op("neg", s, 0, &[x]);
                b.op("neg", s, 0, &[y]);
            },
        ),
        (
            "a call with another result",
            Some("match operand types"),
            &|b, x, t, s| {
                let p = b.param(t, 0);
                let body = b.region(&[t], &[p]);
                b.call(s, body, 0, &[x]);
                b.region(&[], &[x]);
            },
        ),
        (
            "an unknown operation",
            Some("no operation no_such_operation"),
            &|b, x, t, _| {
                b.op("no_such_operation", t, 0, &[x]);
            },
        ),
    ];
    let mut wrong = vec![];
    for (name, refusal, add) in cases {
        let (mut b, x, t, s) = start();
        add(&mut b, x, t, s);
        let answer = proposal_harness::check(&b.finish().unwrap());
        let right = match (&answer, refusal) {
            (Ok(a), None) => *a == alone,
            (Err(e), Some(why)) => e.detail.contains(why),
            _ => false,
        };
        if !right {
            wrong.push(format!("{name}: {answer:?}"))
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The SDK refuses this before it sends anything. A proposal from elsewhere gets
/// the same answer from the registry.
#[test]
fn an_unread_node_that_can_fail_is_refused_on_both_ways() {
    let mut b = Builder::default();
    let n = b.variable("T");
    let t = b.tensor(ElementType::F32, None, &[n]);
    let x = b.input(t, 0);
    b.region(&[], &[x]);
    let mut p = b.clone().finish().unwrap();
    let roll = b.op("roll", t, 256, &[x]);
    let reason = "return the terminal dependency of each mandatory effect";
    assert_eq!(b.submit(&mut vec![]).unwrap_err(), reason);
    p.nodes.push(b.inspect().nodes[roll.0 as usize].clone());
    let refusal = proposal_harness::check(&p).unwrap_err();
    assert_eq!(refusal.code, proposal_harness::GRAPH);
    assert!(refusal.detail.ends_with(reason), "{}", refusal.detail);
}

#[test]
fn source_round_trip_keeps_editorial_data() {
    let mut b = Builder::default();
    let ty = b.tensor(ElementType::F32, None, &[]);
    let p = b.input(ty, 0);
    b.region(&[], &[p]);
    let original = proposal_harness::check(&b.clone().finish().unwrap()).unwrap();
    assert!(original.test_root.is_some());
    b.annotate(p, "a\"#\nこんにちは", "line\n\\\u{0}", "(5,1)");
    for lang in [Lang::Rust, Lang::Python] {
        let src = regenerate(&b, lang).unwrap();
        let again = src.reopen().unwrap();
        assert_eq!(again.annotations(), b.annotations());
        assert_eq!(
            proposal_harness::check(&again.finish().unwrap()).unwrap(),
            original
        );
    }
    for lang in [Lang::Torch, Lang::Jax] {
        assert_eq!(regenerate(&b, lang), Err("Unsupported"))
    }
}

#[test]
fn join_compares_resolved_types() {
    let mut b = Builder::default();
    let d = b.literal(2);
    let a = b.tensor(ElementType::F32, None, &[d]);
    let d2 = b.literal(2);
    let c = b.tensor(ElementType::F32, None, &[d2]);
    let z = b.param(a, 0);
    let yes = b.region(&[a], &[z]);
    let y = b.param(c, 0);
    let no = b.region(&[c], &[y]);
    let flag = b.scalar(ElementType::Bool, None);
    let f = b.input(flag, 1);
    let x = b.input(a, 0);
    let branch = b.branch(a, yes, no, &[f, x]);
    b.region(&[], &[branch]);
    proposal_harness::check(&b.finish().unwrap()).unwrap();
}

fn submit(b: &mut Builder) -> Vec<u8> {
    use mf_wire::{Codec, DESIGNS, Frame, MAX_BYTES, MAX_DEPTH, Message};
    let mut out = vec![];
    b.submit(&mut out).unwrap();
    let codec = Codec::new(MAX_BYTES, MAX_DEPTH, &[DESIGNS]).unwrap();
    let f = codec.receive(&mut &out[..]).unwrap().unwrap();
    let body = proposal_harness::answer(f.body);
    assert!(matches!(body, Message::ProposalAnswer(_)), "{body:?}");
    let mut reply = vec![];
    codec
        .send(
            &mut reply,
            Frame {
                request: f.request,
                body,
            },
        )
        .unwrap();
    reply
}

fn validate(b: &mut Builder) -> Option<Vec<u8>> {
    let reply = submit(b);
    b.answer(&reply).unwrap().test_root
}

// Exercise both directions through the same revision-bound wire API as the SDK.
fn assert_delta(a: &Builder, b: &Builder, semantic: bool, editorial: bool) {
    let (mut a, mut b) = (a.clone(), b.clone());
    validate(&mut a);
    validate(&mut b);
    let expected = Delta {
        semantic,
        editorial,
        floors: vec![],
    };
    assert_eq!(a.diff(&b), expected);
    assert_eq!(b.diff(&a), expected);
}

#[test]
fn answers_are_single_use_and_revision_bound() {
    let mut b = Builder::default();
    let ty = b.tensor(ElementType::F32, None, &[]);
    let x = b.input(ty, 0);
    b.region(&[], &[x]);
    let old = submit(&mut b);
    let y = b.op("square", ty, 0, &[x]);
    b.region(&[], &[y]);
    assert!(b.answer(&old).is_err());
    let new = submit(&mut b);
    assert!(b.answer(&old).is_err());
    b.answer(&new).unwrap();
    assert!(b.answer(&new).is_err());
    let last = submit(&mut b);
    b.withdraw();
    assert!(b.answer(&last).is_err());
}

#[test]
fn diff_prunes_scratch_before_validation() {
    let build = |scratch: bool| {
        let mut b = Builder::default();
        if scratch {
            let unused = b.scalar(ElementType::F64, Some(ElementType::F64));
            b.input(unused, 99);
        }
        let t = b.tensor(ElementType::F32, None, &[]);
        let x = b.input(t, 0);
        b.region(&[], &[x]);
        b.annotate(x, "x", "", "");
        (b, t)
    };
    let (a, _) = build(false);
    let (mut b, t) = build(true);
    assert_delta(&a, &b, false, false);
    b.floor(t, ElementType::F32);
    assert_delta(&a, &b, true, false);
}

#[test]
fn exact_hex() {
    assert!(unhex("+1+2+3+4").is_none());
    assert!(unhex(&"+0".repeat(32)).is_none());
}
#[test]
fn annotation_bounds() {
    for i in 0..3 {
        for size in [mf_wire::MAX_TEXT, mf_wire::MAX_TEXT + 1] {
            let mut b = Builder::default();
            let t = b.tensor(ElementType::F32, None, &[]);
            let p = b.input(t, 0);
            b.region(&[], &[p]);
            let text = "x".repeat(size);
            let mut fields = [""; 3];
            fields[i] = &text;
            b.annotate(p, fields[0], fields[1], fields[2]);
            assert_eq!(
                regenerate(&b, Lang::Rust).and_then(|s| s.reopen()).is_ok(),
                size <= mf_wire::MAX_TEXT
            );
            assert_eq!(b.finish().is_ok(), size <= mf_wire::MAX_TEXT);
        }
    }
}

#[test]
fn input_labels_follow_operand_positions_across_allocations() {
    let build = |reverse, moved| {
        let mut b = Builder::default();
        let t = b.tensor(ElementType::F32, None, &[]);
        let mut inputs = [0, 1].map(|slot| b.input(t, if reverse { 1 - slot } else { slot }));
        if reverse {
            inputs.reverse();
        }
        b.annotate(inputs[usize::from(moved)], "image", "source", "5,1");
        let sum = b.op("add", t, 0, &inputs);
        b.region(&[], &[sum]);
        b
    };
    let original = build(false, false);
    assert_delta(&original, &build(true, false), false, false);
    // The same allocation number now refers to the other input.
    assert_delta(&original, &build(true, true), false, true);
}

#[test]
fn diff_distinguishes_source_annotations_from_the_ordered_graph() {
    let build = |reverse: bool| {
        let mut b = Builder::default();
        let mut ports = vec![];
        for i in if reverse { [1, 0] } else { [0, 1] } {
            let d = b.literal(i + 1);
            let ty = b.tensor(ElementType::F32, None, &[d]);
            let x = b.input(ty, i);
            b.annotate(x, &i.to_string(), "", "");
            ports.push(x);
        }
        if reverse {
            ports.reverse();
        }
        b.region(&[], &ports);
        b
    };
    // Neither the ordered root nor label positions depend on creation order.
    assert_delta(&build(false), &build(true), false, false);
}

#[test]
fn new_output_has_no_prior_label_or_floor() {
    use ElementType::*;
    let mut a = Builder::default();
    let t = a.tensor(F32, Some(F16), &[]);
    let x = a.input(t, 0);
    a.annotate(x, "name", "", "");
    a.region(&[], &[x]);
    for prepend in [false, true] {
        let mut b = a.clone();
        let other = b.tensor(F32, Some(F32), &[]);
        let y = b.input(other, 1);
        let results = if prepend { [y, x] } else { [x, y] };
        b.region(&[], &results);
        assert_delta(&a, &b, true, prepend);
        b.floor(t, Bf16);
        assert_delta(&a, &b, true, prepend);
        b.annotate(x, "changed", "", "");
        assert!(a.diff(&b).editorial);
    }
}

#[test]
fn diff_rechecks_unsupported_tuple_types() {
    use ElementType::*;
    let build = |shared: bool| {
        let mut b = Builder::default();
        let d = b.literal(2);
        let v = b.tensor(F32, Some(F16), &[d]);
        let t = if shared {
            v
        } else {
            let another = b.literal(2);
            b.tensor(F32, Some(F16), &[another])
        };
        let x = b.input(v, 0);
        let y = b.input(t, 1);
        let pair = b.tuple(&[v, t]);
        let out = b.op("tuple", pair, 0, &[x, y]);
        b.region(&[], &[out]);
        b
    };
    let (a, b) = (build(false), build(true));
    assert_eq!(
        proposal_harness::check(&a.clone().finish().unwrap()).unwrap(),
        proposal_harness::check(&b.clone().finish().unwrap()).unwrap()
    );
    assert_delta(&a, &b, true, false);
}

#[test]
fn diff_includes_a_separately_declared_signal_type() {
    use ElementType::*;
    let mut a = Builder::default();
    let t = a.tensor(F32, Some(F16), &[]);
    let signal = a.tensor(F32, Some(F16), &[]);
    let x = a.input(t, 0);
    let m = a.region(&[], &[x]);
    a.learning(m, None);
    a.signal(SignalKind::Tap, x, 0, signal);
    let mut b = a.clone();
    b.floor(signal, F32);
    validate(&mut a);
    let err = proposal_harness::check(&b.clone().finish().unwrap()).unwrap_err();
    assert_eq!(err.code, proposal_harness::LEARNING);
    assert!(a.diff(&b).semantic);
    assert!(a.diff(&b).floors.is_empty());
}

#[test]
fn diff_keeps_scan_labels_when_dimension_ids_shift() {
    let build = |scratch| {
        let mut b = Builder::default();
        if scratch {
            b.literal(9);
        }
        let entry = library().find(|e| e.name == "previous").unwrap();
        b.mechanism(entry.name, entry.reference, entry.licence);
        let i = b
            .inspect()
            .nodes
            .iter()
            .position(|n| n.operation() == "scan")
            .unwrap();
        b.annotate(Port(i as u32), "history", "", "");
        b
    };
    assert_delta(&build(false), &build(true), true, false);
}

#[test]
fn diff_preserves_call_scopes_on_insertion() {
    use ElementType::*;
    let mut a = Builder::default();
    let t = a.tensor(F32, Some(F16), &[]);
    let x = a.input(t, 0);
    let p = a.param(t, 0);
    a.annotate(p, "first", "", "");
    let body = a.region(&[t], &[p]);
    let old = a.call(t, body, 0, &[x]);
    a.region(&[], &[old]);
    let mut b = a.clone();
    let t2 = b.tensor(F32, Some(F32), &[]);
    let y = b.input(t2, 1);
    let q = b.param(t2, 0);
    let body = b.region(&[t2], &[q]);
    let new = b.call(t2, body, 0, &[y]);
    for results in [[new, old], [old, new]] {
        b.region(&[], &results);
        assert_delta(&a, &b, true, results[0] == new);
    }
}

#[test]
fn diff_preserves_equal_constant_occurrences() {
    use ElementType::*;
    let mut a = Builder::default();
    let t = a.tensor(F32, Some(F16), &[]);
    let u = a.tensor(F32, Some(F32), &[]);
    let x = a.constant(t, "00000000");
    let y = a.constant(u, "00000000");
    a.annotate(x, "first", "", "");
    a.annotate(y, "second", "", "");
    a.region(&[], &[x, y]);
    let mut b = a.clone();
    b.region(&[], &[y, x]);
    assert_delta(&a, &b, true, true);
    b.floor(t, Bf16);
    assert_delta(&a, &b, true, true);
}

#[test]
fn diff_rechecks_either_repeated_tap() {
    use ElementType::*;
    let mut a = Builder::default();
    let t = a.tensor(F32, Some(F16), &[]);
    let x = a.input(t, 0);
    let model = a.region(&[], &[x]);
    a.learning(model, None);
    let mut taps = vec![];
    for _ in 0..2 {
        let ty = a.tensor(F32, Some(F16), &[]);
        a.signal(SignalKind::Tap, x, 0, ty);
        taps.push(ty);
    }
    for ty in taps {
        let mut b = a.clone();
        b.floor(ty, F32);
        validate(&mut a);
        let err = proposal_harness::check(&b.clone().finish().unwrap()).unwrap_err();
        assert_eq!(err.code, proposal_harness::LEARNING);
        assert!(a.diff(&b).semantic);
        assert!(a.diff(&b).floors.is_empty());
    }
}

#[test]
fn diff_prunes_before_type_resolution() {
    let mut b = Builder::default();
    let t = b.tensor(ElementType::F32, None, &[]);
    let x = b.input(t, 0);
    b.region(&[], &[x]);
    let mut scratch = b.clone();
    scratch.tuple(&[Ty(999999)]);
    assert_eq!(scratch.clone().finish(), b.clone().finish());
    assert_delta(&b, &scratch, false, false);
}

#[test]
fn diff_rechecks_floors_after_pruning() {
    use ElementType::*;
    let mut a = Builder::default();
    let t = a.tensor(F32, Some(F16), &[]);
    let u = a.tensor(F32, Some(F32), &[]);
    let x = a.constant(t, "00000000");
    let y = a.constant(u, "00000000");
    a.annotate(y, "retained", "", "");
    a.region(&[], &[x, y]);
    let mut b = regenerate(&a, Lang::Python).unwrap().reopen().unwrap();
    b.region(&[], &[y]);
    assert_delta(&a, &b, true, true);
    b.floor(u, Bf16);
    assert_delta(&a, &b, true, true);
}

#[test]
fn diff_rechecks_floors_with_unreachable_repeated_declarations() {
    use ElementType::*;
    let build = |scratch| {
        let mut b = Builder::default();
        let t = b.tensor(F32, Some(F16), &[]);
        let u = b.tensor(F32, Some(F32), &[]);
        if scratch {
            b.constant(u, "00000000");
        }
        let x = b.constant(t, "00000000");
        let y = b.constant(u, "00000000");
        b.annotate(x, "one", "", "");
        b.annotate(y, "two", "", "");
        b.region(&[], &[x, y]);
        b
    };
    assert_delta(&build(false), &build(true), true, false);
}

#[test]
fn diff_rechecks_independent_floor_bearing_rows() {
    use ElementType::*;
    let build = |reverse: bool, same_input: bool, reorder_outputs: bool| {
        let mut b = Builder::default();
        let t = b.tensor(F32, Some(F16), &[]);
        let u = if same_input {
            t
        } else {
            b.tensor(F32, Some(F32), &[])
        };
        let x = b.input(t, 0);
        let y = if same_input { x } else { b.input(u, 1) };
        let sites = if reverse {
            let b1 = b.op("square", u, 0, &[y]);
            let a = b.op("square", t, 0, &[x]);
            [a, b1]
        } else {
            [b.op("square", t, 0, &[x]), b.op("square", u, 0, &[y])]
        };
        b.annotate(sites[0], "left", "", "");
        b.annotate(sites[1], "right", "", "");
        let mut outputs = sites;
        if reorder_outputs {
            outputs.reverse();
        }
        b.region(&[], &outputs);
        (b, t, sites[0])
    };
    for (same_input, reorder_outputs) in [(false, false), (false, true), (true, false)] {
        let (a, _, _) = build(false, same_input, false);
        let (mut b, u, site) = build(true, same_input, reorder_outputs);
        let first = proposal_harness::check(&a.clone().finish().unwrap()).unwrap();
        let second = proposal_harness::check(&b.clone().finish().unwrap()).unwrap();
        assert_eq!(first == second, !reorder_outputs);
        assert_delta(&a, &b, true, reorder_outputs);
        b.annotate(site, "updated", "", "");
        assert!(a.diff(&b).editorial);
        b.floor(u, Bf16);
        assert_delta(&a, &b, true, true);
    }
}

#[test]
fn diff_rechecks_replacements_on_reopen() {
    use ElementType::*;
    let mut a = Builder::default();
    let t = a.tensor(F32, Some(F16), &[]);
    let u = a.tensor(F32, Some(F32), &[]);
    let x = a.constant(t, "00000000");
    let y = a.constant(u, "00000000");
    a.annotate(y, "keep", "", "");
    a.region(&[], &[x, y]);
    for mut b in [
        a.clone(),
        regenerate(&a, Lang::Rust).unwrap().reopen().unwrap(),
    ] {
        let z = b.constant(t, "00000000");
        b.region(&[], &[z, y]);
        assert_delta(&a, &b, true, false);
        // Now the survivor has also moved to a different output.
        b.region(&[], &[y, z]);
        assert_delta(&a, &b, true, true);
        b.floor(u, Bf16);
        assert_delta(&a, &b, true, true);
        b.annotate(y, "changed", "", "");
        assert!(a.diff(&b).editorial);
    }
}

#[test]
fn diff_rechecks_unsupported_saved_scopes() {
    use ElementType::*;
    let build = |reuse: bool| {
        let mut b = Builder::default();
        let t = b.tensor(F32, Some(F16), &[]);
        let first = b.input(t, 0);
        let unrelated = b.constant(t, "00000000");
        b.region(&[], &[unrelated]);
        let current = if reuse { first } else { b.input(t, 0) };
        b.annotate(current, "active", "", "");
        b.region(&[], &[current]);
        (b, t)
    };
    let (a, _) = build(true);
    let (mut b, u) = build(false);
    assert_eq!(
        proposal_harness::check(&a.clone().finish().unwrap()).unwrap(),
        proposal_harness::check(&b.clone().finish().unwrap()).unwrap()
    );
    assert_delta(&a, &b, true, false);
    b.floor(u, F32);
    assert_delta(&a, &b, true, false);
}

#[test]
fn diff_rechecks_reordered_floor_bearing_saves() {
    use ElementType::*;
    let build = |count: bool, scratch: bool, swap: bool| {
        let mut b = Builder::default();
        let t = b.tensor(F32, Some(F16), &[]);
        let u = b.tensor(F32, Some(F32), &[]);
        if count {
            b.count(12);
        }
        if scratch {
            b.constant(t, "00000000");
        }
        let x = b.constant(t, "00000000");
        let y = b.constant(u, "00000000");
        b.annotate(x, "left", "", "");
        b.annotate(y, "right", "", "");
        b.region(&[], &[x, y]);
        if swap {
            b.region(&[], &[y, x]);
        }
        (b, t)
    };
    let (a, _) = build(false, false, false);
    for (count, scratch) in [(false, false), (true, false), (false, true), (true, true)] {
        let (mut b, u) = build(count, scratch, true);
        assert_delta(&a, &b, true, true);
        b.floor(u, Bf16);
        assert_delta(&a, &b, true, true);
    }
}

#[test]
fn diff_rechecks_calls_with_unsupported_types() {
    use ElementType::*;
    let build = |reverse: bool| {
        let mut b = Builder::default();
        let t = b.tensor(F32, None, &[]);
        let x = b.input(t, 0);
        let mut calls = vec![];
        let mut neg = None;
        for k in if reverse { [1, 0] } else { [0, 1] } {
            let u = b.tensor(F32, Some([F16, F32][k]), &[]);
            if k == 0 {
                neg = Some(u);
            }
            let c = b.constant(u, "00000000");
            let op = ["neg", "square"][k];
            let y = b.op(op, u, 0, &[c]);
            b.annotate(c, op, "", "");
            let body = b.region(&[t], &[y]);
            let call = b.call(u, body, 0, &[x]);
            b.annotate(call, op, "", "");
            calls.push(call);
        }
        b.region(&[], &calls);
        proposal_harness::check(&b.clone().finish().unwrap()).unwrap();
        (b, neg.unwrap())
    };
    let (a, _) = build(false);
    let (mut b, u) = build(true);
    assert_delta(&a, &b, true, true);
    b.floor(u, Bf16);
    assert_delta(&a, &b, true, true);
}

#[test]
fn diff_rechecks_ambiguous_groups_without_inventing_individual_edits() {
    use ElementType::*;
    let build = |reverse: bool| {
        let mut b = Builder::default();
        let t = b.tensor(F32, Some(F16), &[]);
        let u = b.tensor(F32, Some(F32), &[]);
        let x = b.constant(t, "00000000");
        let y = b.constant(u, "00000000");
        b.annotate(x, "one", "", "");
        b.annotate(y, "two", "", "");
        let other = b.tensor(F32, Some(F16), &[]);
        let input = b.input(other, 10);
        let outputs = if reverse {
            [y, x, input]
        } else {
            [x, y, input]
        };
        b.region(&[], &outputs);
        (b, other)
    };
    let (a, _) = build(false);
    let (mut b, u) = build(true);
    assert_delta(&a, &b, true, true);
    b.floor(u, Bf16);
    assert_delta(&a, &b, true, true);
}

#[test]
fn diff_repeated_operations_keep_labels_editorial() {
    let build = |names: [&str; 2]| {
        let mut b = Builder::default();
        let t = b.tensor(ElementType::F32, None, &[]);
        let x = b.input(t, 0);
        let ys = names.map(|name| {
            let y = b.op("square", t, 0, &[x]);
            b.annotate(y, name, "", "");
            y
        });
        b.region(&[], &ys);
        b
    };
    let a = build(["one", "two"]);
    let b = build(["two", "one"]);
    assert_eq!(a.clone().finish(), b.clone().finish());
    assert_delta(&a, &b, false, true);
}

#[test]
fn diff_rechecks_when_floor_edits_cancel_an_output_reorder() {
    use ElementType::*;
    let mut a = Builder::default();
    let t = a.tensor(F32, Some(F16), &[]);
    let u = a.tensor(F32, Some(F32), &[]);
    let x = a.constant(t, "00000000");
    let y = a.constant(u, "00000000");
    a.region(&[], &[x, y]);
    let mut b = regenerate(&a, Lang::Rust).unwrap().reopen().unwrap();
    b.floor(t, F32);
    b.floor(u, F16);
    b.region(&[], &[y, x]);
    assert_delta(&a, &b, true, false);
}

#[test]
fn diff_follows_scan_bodies_and_ordered_operand_uses() {
    use ElementType::*;
    let build = |reverse: bool| {
        let mut b = Builder::default();
        if reverse {
            b.literal(42);
        }
        let steps = b.literal(3);
        let t = b.tensor(F32, None, &[]);
        let seq = b.tensor(F32, None, &[steps]);
        let x = b.input(t, 0);
        let xs = b.input(seq, 1);
        let mut results = vec![];
        let mut scans = vec![];
        for op in if reverse {
            ["neg", "square"]
        } else {
            ["square", "neg"]
        } {
            let p = b.param(t, 0);
            let q = b.param(t, 1);
            let y = b.op(op, t, 0, &[p]);
            let body = b.region(&[t, t], &[y, q]);
            let pair = b.tuple(&[t, seq]);
            let scan = b.scan(pair, body, steps, 0, false, 1, &[x, xs]);
            b.annotate(scan, op, "", "");
            scans.push(scan);
            let out = b.op("proj", t, 0, &[scan]);
            results.push(out);
        }
        let z = b.constant(t, "00000000");
        let w = b.constant(t, "00000000");
        b.annotate(z, "minuend", "", "");
        b.annotate(w, "subtrahend", "", "");
        let sub = b.op("sub", t, 0, &[z, w]);
        results.push(sub);
        b.region(&[], &results);
        proposal_harness::check(&b.clone().finish().unwrap()).unwrap();
        (b, [scans[0], z])
    };
    let (a, _) = build(false);
    let (b, sites) = build(true);
    assert_delta(&a, &b, true, true);
    for port in sites {
        let mut edited = b.clone();
        edited.annotate(port, "changed", "", "");
        assert!(a.diff(&edited).editorial);
    }
}

#[test]
fn diff_rechecks_reopened_binding_and_role_edits() {
    use ElementType::*;
    for bindings in [true, false] {
        let mut a = Builder::default();
        let t = a.tensor(F32, Some(F16), &[]);
        let u = a.tensor(F32, Some(F32), &[]);
        let x = a.constant(t, "00000000");
        let y = a.constant(u, "00000000");
        let mark = |b: &mut Builder, left, right| {
            if bindings {
                b.bind(left, [1; 32]);
                b.bind(right, [2; 32]);
            } else {
                b.role(left, RoleKind::Output, "");
                b.role(right, RoleKind::Buffer, "");
            }
        };
        mark(&mut a, x, y);
        a.region(&[], &[x, y]);
        let mut b = regenerate(&a, Lang::Python).unwrap().reopen().unwrap();
        mark(&mut b, y, x);
        b.floor(t, F32);
        b.floor(u, F16);
        b.region(&[], &[y, x]);
        assert_eq!(
            proposal_harness::check(&a.clone().finish().unwrap()).unwrap(),
            proposal_harness::check(&b.clone().finish().unwrap()).unwrap()
        );
        assert_delta(&a, &b, true, false);
    }
}

#[test]
fn diff_compares_equal_operands_by_ordered_root() {
    let mut base = Builder::default();
    let t = base.tensor(ElementType::F32, None, &[]);
    let x = base.constant(t, "00000000");
    base.region(&[], &[x]);
    let make = |reverse, repeated| {
        let mut b = base.clone();
        let y = b.constant(t, "00000000");
        let args = if reverse { [y, x] } else { [x, y] };
        b.annotate(y, if reverse { "new" } else { "old" }, "", "");
        if repeated {
            b.region(&[], &[args[0], args[1], args[1]]);
        } else {
            let z = b.op("sub", t, 0, &args);
            b.region(&[], &[z]);
        }
        b
    };
    for repeated in [true, false] {
        let (a, b) = (make(false, repeated), make(true, repeated));
        assert_eq!(
            proposal_harness::check(&a.clone().finish().unwrap()).unwrap(),
            proposal_harness::check(&b.clone().finish().unwrap()).unwrap()
        );
        assert_delta(&a, &b, false, true);
    }
}

#[test]
fn diff_rechecks_replacements_on_different_operands() {
    use ElementType::*;
    let mut base = Builder::default();
    let t = base.tensor(F32, Some(F16), &[]);
    let u = base.tensor(F32, Some(F32), &[]);
    let x = base.constant(t, "00000000");
    let y = base.constant(u, "00000000");
    base.region(&[], &[x, y]);
    let make = |ty, operand, label: &str, sub: bool| {
        let mut b = base.clone();
        let z = if sub {
            let rhs = b.constant(ty, "00000000");
            b.annotate(rhs, label, "", "");
            b.op("sub", ty, 0, &[operand, rhs])
        } else {
            let z = b.op("neg", ty, 0, &[operand]);
            b.annotate(z, label, "", "");
            z
        };
        b.region(&[], &[x, y, z]);
        proposal_harness::check(&b.clone().finish().unwrap()).unwrap();
        b
    };
    for sub in [false, true] {
        let (a, b) = (make(t, x, "one", sub), make(u, y, "two", sub));
        assert_delta(&a, &b, true, true);
    }
}

#[test]
fn diff_hash_cons_equal_operands() {
    let make = |shared| {
        let mut b = Builder::default();
        let t = b.tensor(ElementType::F32, None, &[]);
        let x = b.constant(t, "00000000");
        let y = if shared { x } else { b.constant(t, "00000000") };
        let sub = b.op("sub", t, 0, &[x, y]);
        let out = b.op("neg", t, 0, &[sub]);
        b.annotate(out, if shared { "shared" } else { "split" }, "", "");
        b.region(&[], &[out]);
        proposal_harness::check(&b.clone().finish().unwrap()).unwrap();
        b
    };
    let (a, b) = (make(true), make(false));
    assert_delta(&a, &b, false, true);
}

#[test]
fn diff_rechecks_reordered_writers() {
    use ElementType::*;
    let make = |reverse: bool, same_body: bool, same_signal: bool, edit: bool| {
        let mut b = Builder::default();
        let t = b.tensor(F32, None, &[]);
        let w = b.weight(t, 1, 0);
        let ta = b.tensor(F32, Some(F16), &[]);
        let tb = if same_signal {
            ta
        } else {
            b.tensor(F32, Some(F32), &[])
        };
        let x = b.input(ta, 0);
        let y = b.input(tb, 1);
        let m = b.region(&[], &[w, x, y]);
        b.learning(m, None);
        let part = b.part(1, 0, PartGroup::Local);
        let left = b.signal(SignalKind::Tap, x, 0, ta);
        let right = b.signal(SignalKind::Tap, y, 0, tb);
        let mut after = None;
        for k in if reverse { [1, 0] } else { [0, 1] } {
            let old = b.param(t, 0);
            b.annotate(
                old,
                if edit && k == 0 {
                    "changed"
                } else {
                    ["first", "second"][k]
                },
                "",
                "",
            );
            let out = if same_body || k == 0 {
                old
            } else {
                b.op("neg", t, 0, &[old])
            };
            let rule = b.region(&[t, [ta, tb][k]], &[out]);
            let sig = if same_signal { left } else { [left, right][k] };
            after = Some(b.update(rule, &[sig], &[part], &[], after));
        }
        b.learning(m, None);
        proposal_harness::check(&b.clone().finish().unwrap()).unwrap();
        b
    };
    for (body, signal) in [(false, false), (false, true), (true, false), (true, true)] {
        let a = make(false, body, signal, false);
        let b = make(true, body, signal, false);
        let edited = make(true, body, signal, true);
        assert_delta(&b, &edited, true, true);
        assert_delta(&a, &b, true, true);
    }
}

#[test]
fn diff_rechecks_binding_edits_even_when_floors_stay_equal() {
    let mut a = Builder::default();
    let t = a.tensor(ElementType::F32, None, &[]);
    let x = a.constant(t, "00000000");
    let y = a.constant(t, "00000000");
    a.bind(x, [1; 32]);
    a.bind(y, [2; 32]);
    a.region(&[], &[x, y]);
    let mut b = regenerate(&a, Lang::Rust).unwrap().reopen().unwrap();
    b.bind(x, [2; 32]);
    b.bind(y, [1; 32]);
    b.region(&[], &[y, x]);
    assert_eq!(
        proposal_harness::check(&a.clone().finish().unwrap()).unwrap(),
        proposal_harness::check(&b.clone().finish().unwrap()).unwrap()
    );
    assert_delta(&a, &b, true, false);
}

#[test]
fn diff_requires_a_current_ordered_root() {
    let mut a = Builder::default();
    let t = a.tensor(ElementType::F32, None, &[]);
    let x = a.input(t, 0);
    a.region(&[], &[x]);
    assert!(a.diff(&a).semantic);
    let root = validate(&mut a).unwrap();
    assert!(!a.diff(&a).semantic);
    let mut pending = a.clone();
    let reply = submit(&mut pending);
    assert!(a.diff(&pending).semantic);
    let mut invalid = reply.clone();
    invalid.push(0);
    assert!(pending.answer(&invalid).is_err());
    assert!(a.diff(&pending).semantic);
    pending.answer(&reply).unwrap();
    assert!(!a.diff(&pending).semantic);
    let mut b = a.clone();
    b.annotate(x, "left", "note", "(1,2)");
    assert_eq!(
        a.diff(&b),
        Delta {
            semantic: false,
            editorial: true,
            floors: vec![]
        }
    );
    let mut reopened = regenerate(&b, Lang::Rust).unwrap().reopen().unwrap();
    assert!(b.diff(&reopened).semantic);
    assert_eq!(validate(&mut reopened).unwrap(), root);
    assert!(!b.diff(&reopened).semantic);
    let y = b.op("neg", t, 0, &[x]);
    b.region(&[], &[y]);
    assert!(a.diff(&b).semantic);
    assert_ne!(validate(&mut b).unwrap(), root);
    assert!(a.diff(&b).semantic && a.diff(&b).editorial);
    reopened.withdraw();
    assert!(a.diff(&reopened).semantic);
}

#[test]
fn diff_orders_operands_and_child_bodies_not_declarations() {
    let make = |reverse_declarations, reverse_inputs, op: &str| {
        let mut b = Builder::default();
        let t = b.tensor(ElementType::F32, None, &[]);
        let param = b.param(t, 0);
        let out = b.op(op, t, 0, &[param]);
        let body = b.region(&[t], &[out]);
        let mut args = if reverse_declarations {
            let y = b.input(t, 1);
            [b.input(t, 0), y]
        } else {
            [b.input(t, 0), b.input(t, 1)]
        };
        if reverse_inputs {
            args.reverse();
        }
        let sum = b.op("add", t, 0, &args);
        let callee = b.call(t, body, 0, &[sum]);
        b.region(&[], &[callee]);
        b
    };
    let a = make(false, false, "square");
    assert_delta(&a, &make(true, false, "square"), false, false);
    assert_delta(&a, &make(false, true, "square"), true, false);
    assert_delta(&a, &make(false, false, "neg"), true, false);
}

#[test]
fn diff_rechecks_outside_the_primal_digest() {
    let mut a = Builder::default();
    let t = a.tensor(ElementType::F32, None, &[]);
    let x = a.input(t, 0);
    let root = a.region(&[], &[x]);
    let digest = validate(&mut a).unwrap();
    let mut bound = a.clone();
    bound.bind(x, [1; 32]);
    let mut learning = a.clone();
    learning.learning(root, None);
    learning.signal(SignalKind::Tap, x, 0, t);
    for mut b in [bound, learning] {
        assert_eq!(validate(&mut b).unwrap(), digest);
        assert!(b.diff(&b).semantic);
        assert!(a.diff(&b).semantic);
    }
    let mut scratch = a.clone();
    let dead = scratch.constant(t, "00000000");
    scratch.bind(dead, [3; 32]);
    assert_delta(&a, &scratch, false, false);
    let mut floor = a.clone();
    floor.floor(t, ElementType::F16);
    assert!(validate(&mut floor).is_none());
    assert!(floor.diff(&floor).semantic);
    assert!(a.diff(&floor).semantic);
    assert!(a.diff(&floor).floors.is_empty());
}

#[test]
fn diff_rechecks_colliding_saves_and_former_child_scopes() {
    use ElementType::*;
    for child in [false, true] {
        let mut a = Builder::default();
        let t = a.tensor(F32, Some(F16), &[]);
        let u = a.tensor(F32, Some(F16), &[]);
        let x = a.constant(t, "00000000");
        let y = a.constant(u, "00000000");
        let old = a.region(&[], &[x]);
        let next = a.region(&[], &[y]);
        a.floor(u, F32);
        a.annotate(x, "one", "", "");
        a.annotate(y, "two", "", "");
        a.bind(x, [1; 32]);
        a.bind(y, [2; 32]);
        if child {
            let call = a.call(t, old, 0, &[]);
            a.region(&[], &[x, y, call]);
        } else {
            a.region(&[], &[x, y]);
        }
        let mut b = regenerate(&a, Lang::Python).unwrap().reopen().unwrap();
        b.floor(t, F32);
        b.floor(u, F16);
        b.annotate(x, "two", "", "");
        b.annotate(y, "one", "", "");
        b.bind(x, [2; 32]);
        b.bind(y, [1; 32]);
        if child {
            let call = b.call(u, next, 0, &[]);
            b.region(&[], &[y, x, call]);
        } else {
            b.region(&[], &[y, x]);
        }
        assert_eq!(
            proposal_harness::check(&a.clone().finish().unwrap()).unwrap(),
            proposal_harness::check(&b.clone().finish().unwrap()).unwrap()
        );
        // Swapping both labels and outputs preserves the labels at
        // each position, including the shared constant in the child.
        assert_delta(&a, &b, true, false);
    }
}

#[test]
fn diff_uses_only_the_checked_root_after_many_saves() {
    for growing in [false, true] {
        let mut a = Builder::default();
        let t = a.tensor(ElementType::F32, None, &[]);
        let x = a.input(t, 0);
        let mut y = x;
        for _ in 0..384 {
            y = a.op("neg", t, 0, &[y]);
            if growing {
                a.region(&[], &[y]);
            }
        }
        if !growing {
            for _ in 0..384 {
                a.region(&[], &[y]);
            }
            a.region(&[], &[x]);
        }
        let mut b = regenerate(&a, Lang::Rust).unwrap().reopen().unwrap();
        assert_eq!(validate(&mut a).unwrap(), validate(&mut b).unwrap());
        let start = std::time::Instant::now();
        assert!(!a.diff(&b).semantic);
        eprintln!("384 saves, growing {growing}, diff {:?}", start.elapsed());
    }
}

// W2-Q15.3 and architecture 1703, 1711: a draft can be compared before sealing.
#[test]
fn diff_rechecks_an_unfinished_reopened_baseline() {
    let mut b = Builder::default();
    let ty = b.tensor(ElementType::F32, None, &[]);
    let x = b.input(ty, 0);
    let baseline = regenerate(&b, Lang::Rust).unwrap().reopen().unwrap();
    assert!(baseline.inspect().root.is_none());
    b.region(&[], &[x]);
    assert!(validate(&mut b).is_some());
    assert_eq!(
        baseline.diff(&b),
        Delta {
            semantic: true,
            editorial: false,
            floors: vec![]
        }
    );
    b.annotate(x, "input", "", "");
    assert_eq!(
        baseline.diff(&b),
        Delta {
            semantic: true,
            editorial: true,
            floors: vec![]
        }
    );
}

#[test]
fn copied_closed_body_keeps_later_labels_and_distinct_calls() {
    use ElementType::*;
    let build = |copy, moved| {
        let mut b = Builder::default();
        let d = b.literal(2);
        let t = b.tensor(F32, None, &[d]);
        let x = b.input(t, 0);
        let p = b.param(t, 0);
        let first = b.region(&[t], &[p]);
        let (second, formal) = if copy {
            let width = b.literal(2);
            let ty = b.tensor(F32, None, &[width]);
            let other = b.param(ty, 0);
            (b.region(&[ty], &[other]), other)
        } else {
            (first, p)
        };
        let q = b.param(t, 0);
        let y = b.op("neg", t, 0, &[q]);
        let last = b.region(&[t], &[y]);
        let a = b.call(t, first, 0, &[x]);
        let c = b.call(t, second, 0, &[x]);
        let z = b.call(t, last, 0, &[x]);
        b.region(&[], &[a, c, z]);
        b.annotate(formal, "formal", "", "");
        b.annotate(y, "later", "", "");
        b.annotate(if moved { a } else { c }, "call", "", "");
        b
    };
    let shared = build(false, false);
    let copied = build(true, false);
    assert_delta(&shared, &copied, false, false);
    assert_eq!(copied.annotations()[&(2, 0, 0)].name, "later");
    assert_delta(&shared, &build(true, true), false, true);
}

#[test]
fn conflicting_label_keeps_its_owning_body() {
    let build = |target: &str, reuse: bool| {
        let mut b = Builder::default();
        let t = b.tensor(ElementType::F32, None, &[]);
        let x = b.input(t, 0);
        let mut calls = Vec::new();
        for name in ["neg", "square"] {
            let mut first = None;
            for copy in [false, true] {
                if reuse
                    && name != target
                    && let Some(body) = first
                {
                    calls.push(b.call(t, body, 0, &[x]));
                    continue;
                }
                let p = b.param(t, 0);
                let result = b.op(name, t, 0, &[p]);
                let label = if copy && name == target {
                    "alternate"
                } else {
                    "base"
                };
                b.annotate(result, label, "", "");
                let body = b.region(&[t], &[result]);
                first = Some(body);
                calls.push(b.call(t, body, 0, &[x]));
            }
        }
        b.region(&[], &calls);
        b
    };
    for reuse in [false, true] {
        let a = build("neg", reuse);
        let b = build("square", reuse);
        assert_ne!(a.annotations(), b.annotations());
        assert_delta(&a, &b, false, true);
    }
}

#[test]
fn sdk_and_air_prune_the_same_conversions() {
    use ElementType::*;
    use mf_air::{AirBuilder, DType as D, Op, Precision, Type, registry};
    let kinds = [
        (I8, D::I8),
        (I16, D::I16),
        (I32, D::I32),
        (I64, D::I64),
        (U8, D::U8),
        (U16, D::U16),
        (U32, D::U32),
        (U64, D::U64),
        (F8e4m3, D::F8E4M3),
        (F8e5m2, D::F8E5M2),
        (F16, D::F16),
        (Bf16, D::BF16),
        (F32, D::F32),
        (F64, D::F64),
    ];
    let ty = |requested| {
        Type::Scalar(Precision {
            requested,
            floor: None,
            unit: None,
        })
    };
    for (src, a) in kinds {
        for (dst, z) in kinds {
            let mut b = Builder::default();
            let input = b.scalar(src, None);
            let output = b.scalar(dst, None);
            let x = b.input(input, 0);
            b.op("convert", output, 0, &[x]);
            b.region(&[], &[x]);

            let mut g = AirBuilder::new();
            let x = g.op(Op::builtin("input", ty(a), 0), &[]);
            let convert = registry::lookup("convert", 1).unwrap().clone();
            g.op(Op::new(convert, ty(z), [0; 2]), &[x]);
            let root = g.region(&[], &[x]);
            assert_eq!(
                b.finish().is_ok(),
                g.validate(root).is_ok(),
                "{a:?} to {z:?}"
            );
        }
    }
}

#[test]
fn a_slot_kind_is_separate_from_its_class() {
    let send = |tag: fn(&mut Builder, Port)| {
        let mut b = Builder::default();
        let n = b.variable("T");
        let item = b.tensor(ElementType::F32, None, &[]);
        let xs = b.tensor(ElementType::F32, None, &[n]);
        let p = b.param(item, 0);
        let body = b.region(&[item, item], &[p]);
        let (x, data) = (b.input(item, 0), b.input(xs, 1));
        let y = b.scan(item, body, n, 0, true, 1, &[x, data]);
        tag(&mut b, y);
        b.region(&[], &[y]);
        b.finish()
    };
    // The memory example of the design guide: a kind and a class together.
    let good = send(|b, y| b.slot(y, "memory", FlowClass::ScanState)).unwrap();
    assert!(proposal_harness::check(&good).unwrap().test_root.is_none());
    // The name of a class is an ordinary kind and permits nothing.
    let narrow = send(|b, y| b.slot(y, "scan/state", FlowClass::Tokenwise)).unwrap();
    assert!(
        proposal_harness::check(&narrow)
            .unwrap_err()
            .detail
            .contains("information flow")
    );
    // A slot without a class, or a writing axis without a slot, is no contract.
    assert!(send(|b, y| b.role(y, RoleKind::Mechanism, "memory")).is_err());
    assert!(send(|b, y| b.writes(y, 1, 0, Direction::Forward)).is_err());
    let written =
        |direction: fn(&mut Builder, Port)| proposal_harness::check(&send(direction).unwrap());
    // The writing axis is part of the contract and of no digest.
    assert_eq!(
        written(|b, y| {
            b.slot(y, "memory", FlowClass::ScanState);
            b.writes(y, 1, 0, Direction::Backward);
        }),
        proposal_harness::check(&good)
    );
    // Neither is the class, while another kind is another design.
    let wide = send(|b, y| b.slot(y, "memory", FlowClass::Global)).unwrap();
    assert_eq!(
        proposal_harness::check(&wide),
        proposal_harness::check(&good)
    );
    let other = send(|b, y| b.slot(y, "state", FlowClass::ScanState)).unwrap();
    assert_ne!(
        proposal_harness::check(&other),
        proposal_harness::check(&good)
    );
    // The graph keeps both, so a later edit is held to them.
    let kept = send(|b, y| {
        b.slot(y, "memory", FlowClass::ScanState);
        b.writes(y, 1, 0, Direction::Backward);
    })
    .unwrap();
    let design = proposal_harness::Design::build(&kept).unwrap();
    let part = design.root();
    let slots: Vec<_> = part
        .graph
        .rows()
        .iter()
        .filter_map(|row| match &row.kind {
            mf_air::Kind::Op(op) => match &op.role {
                mf_air::Role::Mechanism(slot) => Some(slot.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        slots,
        [mf_air::Slot {
            kind: "memory".into(),
            class: mf_air::InfoFlow::ScanState,
            writing: Some(mf_air::Writing {
                port: 1,
                axis: 0,
                backward: true,
            }),
        }]
    );
    assert!(
        written(|b, y| {
            b.slot(y, "memory", FlowClass::ScanState);
            b.writes(y, 1, 0, Direction::Forward);
        })
        .unwrap_err()
        .detail
        .contains("writing direction")
    );
}
