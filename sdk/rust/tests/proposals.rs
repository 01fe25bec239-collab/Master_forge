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
        assert!(
            b.answer(&bytes)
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
    let mut bad = b.clone();
    let other = bad.scalar(ElementType::Bool, None);
    let flag = bad.input(other, 1);
    let no = bad.region(&[], &[flag]);
    bad.branch(v, Block(0), no, &[flag]);
    cases.push(bad);
    b.withdraw();
    cases.push(b);
    for invalid in cases {
        let mut frame = vec![];
        assert!(invalid.submit(&mut frame).is_err());
        assert!(frame.is_empty());
    }
}
