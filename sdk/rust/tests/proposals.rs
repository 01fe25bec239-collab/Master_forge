use mf_sdk::air::sdk::*;
use mf_types::Reason;
use std::path::Path;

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
    assert_eq!(before.clone().finish(), b.clone().finish());
    assert!(!before.diff(&b).editorial);
    for lang in [Lang::Rust, Lang::Python] {
        let mut reopened = regenerate(&b, lang).unwrap().reopen().unwrap();
        assert!(reopened.annotations().is_empty());
        reopened.region(&[], &[live, scratch]);
        assert_eq!(reopened.annotations()[&(0, 1, 0)].name, "scratch");
        assert!(b.diff(&reopened).editorial);
    }
}
