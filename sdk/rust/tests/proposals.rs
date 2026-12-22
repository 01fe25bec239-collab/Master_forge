use mf_sdk::air::sdk::*;
use mf_types::Reason;
use std::path::Path;

/// Neither way out of the draft accepts the unread node, and nothing is sent.
fn assert_unread(b: &Builder, node: u32) {
    assert!(b.clone().finish().is_err());
    let mut bytes = Vec::new();
    assert_eq!(
        b.clone().submit(&mut bytes).unwrap_err(),
        format!("node {node} is never read; use it or remove it")
    );
    assert!(bytes.is_empty());
}

/// The label view of a draft leaves an unread node out unless it can fail.
fn label_view_skips_unread(b: &Builder, read: Port) -> bool {
    let mut b = b.clone();
    b.annotate(read, "read", "", "");
    !b.annotations().is_empty()
}

#[test]
fn an_unread_node_is_refused_by_its_draft_number() {
    let start = || {
        let mut b = Builder::default();
        let t = b.tensor(ElementType::F32, None, &[]);
        let x = b.input(t, 0);
        (b, t, x)
    };
    // An input, a constant and a pure operation, each before the design is read.
    for case in 0..3 {
        let (mut b, t, x) = start();
        let dead = match case {
            0 => b.input(t, 1),
            1 => b.constant(t, "00000000"),
            _ => b.op("neg", t, 0, &[x]),
        };
        let y = b.op("square", t, 0, &[x]);
        b.region(&[], &[y]);
        assert_unread(&b, 1);
        for lang in [Lang::Rust, Lang::Python] {
            assert_unread(&regenerate(&b, lang).unwrap().reopen().unwrap(), 1);
        }
        // Reading it settles the refusal.
        b.region(&[], &[y, dead]);
        assert_eq!(b.finish().unwrap().nodes.len(), 3);
    }
    // The first of several, also if only an unread node reads it.
    let (mut b, t, x) = start();
    let first = b.op("neg", t, 0, &[x]);
    b.op("neg", t, 0, &[first]);
    b.region(&[], &[x]);
    assert_unread(&b, 1);
    // A body that is never called, and a dead node in one that is.
    let (mut b, t, x) = start();
    let p = b.param(t, 0);
    let body = b.region(&[t], &[p]);
    b.region(&[], &[x]);
    assert_unread(&b, 1);
    let y = b.call(t, body, 0, &[x]);
    b.region(&[], &[y]);
    assert_eq!(b.clone().finish().unwrap().nodes.len(), 3);
    b.param(t, 0);
    assert_unread(&b, 3);
    // An imported mechanism that nothing calls.
    let mut b = Builder::default();
    let entry = library().find(|e| e.name == "rms").unwrap();
    b.mechanism(entry.name, entry.reference, entry.licence);
    let t = b.tensor(ElementType::F32, None, &[]);
    let x = b.input(t, 0);
    b.region(&[], &[x]);
    assert_unread(&b, 0);
}

#[test]
fn signals_objectives_and_rules_read_their_nodes() {
    let mut b = Builder::default();
    let t = b.tensor(ElementType::F32, None, &[]);
    let x = b.input(t, 0);
    let w = b.weight(t, 7, 0);
    let tapped = b.op("square", t, 0, &[x]);
    let model = b.region(&[], &[x, w]);
    let p = b.param(t, 0);
    let q = b.param(t, 1);
    let loss = b.op("add", t, 0, &[p, q]);
    b.role(loss, RoleKind::Objective, "");
    let objective = b.region(&[t, t], &[loss]);
    let new = b.param(t, 1);
    let rule = b.region(&[t, t], &[new]);
    // Before the learning record names them, only the last region is a root.
    assert_unread(&b, 0);
    b.learning(model, Some(objective));
    assert_unread(&b, 2);
    let tap = b.signal(SignalKind::Tap, tapped, 0, t);
    assert_unread(&b, 6);
    let part = b.part(7, 0, PartGroup::Local);
    b.update(rule, &[tap], &[part], &[], None);
    assert_eq!(b.finish().unwrap().nodes.len(), 7);
}

#[test]
fn unused_declarations_still_fall_away() {
    let mut b = Builder::default();
    let t = b.tensor(ElementType::F32, None, &[]);
    let x = b.input(t, 0);
    b.region(&[], &[x]);
    let bare = b.clone().finish().unwrap();
    let nine = b.literal(9);
    b.tensor(ElementType::F64, None, &[nine]);
    b.region(&[t], &[x]);
    b.region(&[], &[x]);
    assert_eq!(b.finish().unwrap(), bare);
}

#[test]
fn exact_counts_and_inactive_refusals() {
    let mut b = Builder::default();
    for n in [0, u32::MAX] {
        assert_eq!(b.count(n), n)
    }
    assert!(b.apply_json(r#"["count",true]"#).is_err());
    let d = b.literal(2);
    let v = b.tensor(ElementType::F32, None, &[d]);
    let x = b.input(v, 0);
    b.region(&[], &[x]);
    let before = b.inspect().clone();
    // JOIN recorded replies until the service implements revision checks.
    for (name, why) in [
        ("old-generation", Reason::StaleHead),
        ("permission-denied", Reason::Denied),
    ] {
        let file = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../schemas/recorded/{name}.bin"));
        let bytes = std::fs::read(file).unwrap();
        let codec =
            mf_wire::Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, &[mf_wire::DESIGNS])
                .unwrap();
        let mut submission = vec![];
        b.submit(&mut submission).unwrap();
        let mut answer = codec.receive(&mut &bytes[..]).unwrap().unwrap();
        answer.request = codec
            .receive(&mut &submission[..])
            .unwrap()
            .unwrap()
            .request;
        let mut reply = vec![];
        codec.send(&mut reply, answer).unwrap();
        assert!(
            b.answer(&reply)
                .unwrap_err()
                .starts_with(&why.code().get().to_string())
        );
        assert_eq!(b.inspect(), &before);
    }
    let mut cases = vec![];
    let mut bad = b.clone();
    bad.guard(v, 5);
    cases.push(bad);
    let mut bad = b.clone();
    bad.dimension("floordiv", d, None, Some(0));
    cases.push(bad);
    let mut bad = b.clone();
    bad.implementation(99);
    cases.push(bad);
    b.withdraw();
    cases.push(b);
    for mut invalid in cases {
        let mut frame = vec![];
        assert!(invalid.submit(&mut frame).is_err());
        assert!(frame.is_empty());
    }
}

#[test]
fn annotations_number_operands_before_bodies_and_signals_after_results() {
    let mut b = Builder::default();
    let t = b.tensor(ElementType::F32, None, &[]);
    let outer = b.param(t, 0);
    let second = b.region(&[t], &[outer]);
    let inner = b.param(t, 0);
    let first = b.region(&[t], &[inner]);
    let x = b.input(t, 0);
    let y = b.call(t, first, 0, &[x]);
    let z = b.call(t, second, 0, &[y]);
    let again = b.call(t, first, 1, &[x]);
    let model = b.region(&[], &[z, again, x]);
    let last = b.input(t, 2);
    let tap = b.input(t, 1);
    b.learning(model, None);
    for node in [tap, x, last] {
        b.signal(SignalKind::Tap, node, 0, t);
    }
    for (port, name) in [
        (outer, "outer"),
        (inner, "inner"),
        (x, "shared"),
        (again, "again"),
        (tap, "tap"),
        (last, "last"),
    ] {
        b.annotate(port, name, "", "");
    }
    let names: Vec<_> = b
        .annotations()
        .into_iter()
        .map(|(key, a)| (key, a.name.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ((0, 2, 0), "shared"),
            ((0, 3, 0), "again"),
            ((0, 4, 0), "tap"),
            ((0, 5, 0), "last"),
            ((1, 0, 0), "inner"),
            ((2, 0, 0), "outer"),
        ]
    );
}

#[test]
fn scratch_labels_survive_reopen_and_rejoin_the_design() {
    let mut b = Builder::default();
    let t = b.tensor(ElementType::F32, None, &[]);
    let scratch = b.input(t, 1);
    let live = b.input(t, 0);
    b.region(&[], &[live]);
    let before = b.clone();
    b.annotate(scratch, "scratch", "", "");
    assert_unread(&before, 0);
    assert_unread(&b, 0);
    assert!(!before.diff(&b).editorial);
    for lang in [Lang::Rust, Lang::Python] {
        let mut reopened = regenerate(&b, lang).unwrap().reopen().unwrap();
        assert!(reopened.annotations().is_empty());
        reopened.region(&[], &[live, scratch]);
        assert_eq!(reopened.annotations()[&(0, 1, 0)].name, "scratch");
        assert!(b.diff(&reopened).editorial);
        let mut joined = before.clone();
        joined.region(&[], &[live, scratch]);
        assert_eq!(joined.finish().unwrap(), reopened.finish().unwrap());
    }
}

#[test]
fn unused_possible_axis_fault_refuses_before_submission() {
    for (op, word) in [("roll", 256), ("reduce_max", 1)] {
        for literal in [false, true] {
            let mut b = Builder::default();
            let n = if literal {
                b.literal(3)
            } else {
                b.variable("T")
            };
            let t = b.tensor(ElementType::F32, None, &[n]);
            let x = b.input(t, 0);
            let output = if op == "roll" {
                t
            } else {
                b.tensor(ElementType::F32, None, &[])
            };
            let y = b.op(op, output, word, &[x]);
            b.region(&[], &[x]);
            assert_unread(&b, 1);
            assert_eq!(label_view_skips_unread(&b, x), literal);
            b.region(&[], &[y]);
            assert_eq!(b.finish().unwrap().nodes.len(), 2);
        }
    }
}

#[test]
fn pruning_checks_only_selected_axes_and_both_reshape_volumes() {
    for (name, setting, out, ok) in [
        ("roll", 257, 0, true),
        ("reduce_max", 2, 1, true),
        ("reduce_max", 3, 2, false),
        ("reshape", 0, 0, false),
        ("reshape", 0, 3, false),
    ] {
        let mut b = Builder::default();
        let t = b.variable("T");
        let n = b.literal(3);
        let a = b.tensor(ElementType::F32, None, &[t, n]);
        let targets = [
            a,
            b.tensor(ElementType::F32, None, &[t]),
            b.tensor(ElementType::F32, None, &[]),
            b.tensor(ElementType::F32, None, &[n]),
        ];
        let x = b.input(a, 0);
        b.op(name, targets[out], setting, &[x]);
        b.region(&[], &[x]);
        assert_unread(&b, 1);
        assert_eq!(label_view_skips_unread(&b, x), ok, "{name} {setting} {out}");
    }
    for factor in [Some(0), Some(1), None] {
        let mut b = Builder::default();
        let count = b.literal(3);
        let n = match factor {
            Some(k) => b.dimension("scale", count, None, Some(k)),
            None => b.variable("T"),
        };
        let a = b.tensor(ElementType::F32, None, &[count]);
        let z = b.tensor(ElementType::F32, None, &[n]);
        let x = b.input(a, 0);
        b.op("reshape", z, 0, &[x]);
        b.region(&[], &[x]);
        assert_unread(&b, 1);
        assert_eq!(label_view_skips_unread(&b, x), factor == Some(1));
    }
}

#[test]
fn pruning_observes_exact_conversion_ranges() {
    use ElementType::*;
    for (from, to, total) in [
        (I8, I16, true),
        (U8, I8, false),
        (I8, U16, false),
        (U8, I16, true),
        (I16, F32, true),
        (I32, F32, false),
        (F64, F32, true),
        (F32, I32, false),
    ] {
        let mut b = Builder::default();
        let a = b.scalar(from, None);
        let z = b.scalar(to, None);
        let x = b.input(a, 0);
        b.op("convert", z, 0, &[x]);
        b.region(&[], &[x]);
        assert_unread(&b, 1);
        assert_eq!(label_view_skips_unread(&b, x), total, "{from:?} to {to:?}");
    }
}

#[test]
fn unused_checked_integer_arithmetic_refuses_before_submission() {
    for (name, inputs) in [
        ("add", 2),
        ("sub", 2),
        ("mul", 2),
        ("neg", 1),
        ("square", 1),
    ] {
        for (element, integer) in [
            (ElementType::I32, true),
            (ElementType::U8, true),
            (ElementType::F32, false),
        ] {
            let mut b = Builder::default();
            let t = b.scalar(element, None);
            let x = b.input(t, 0);
            let y = b.op(name, t, 0, &vec![x; inputs]);
            b.region(&[], &[x]);
            assert_unread(&b, 1);
            assert_eq!(label_view_skips_unread(&b, x), !integer);
            b.region(&[], &[y]);
            assert_eq!(b.finish().unwrap().nodes.len(), 2);
        }
    }
}
