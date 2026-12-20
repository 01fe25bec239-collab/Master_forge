use mf_client::builder::{Builder, ElementType::F32};
use proposal_harness::check;

fn expect(b: Builder, expected: &str) {
    let reply = check(&b.finish().unwrap()).unwrap();
    assert_eq!(reply.note, None);
    let root = reply.test_root.expect("ordered root");
    assert_eq!(
        blake3::Hash::from_bytes(root.try_into().unwrap())
            .to_hex()
            .as_str(),
        expected
    );
}

#[test]
fn add() {
    let mut b = Builder::default();
    let t = b.variable("T");
    let ty = b.tensor(F32, None, &[t]);
    let x = b.input(ty, 0);
    let y = b.input(ty, 1);
    let z = b.op("add", ty, 0, &[x, y]);
    b.region(&[], &[z]);
    expect(
        b,
        "41d7325edb042d6981b035e69cf0ef42e903ae7e7708ef6103c60a9c30592c52",
    );
}
