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

#[test]
fn roll_transpose() {
    let mut b = Builder::default();
    let two = b.literal(2);
    let three = b.literal(3);
    let six = b.literal(6);
    let a = b.tensor(F32, None, &[two, three]);
    let t = b.tensor(F32, None, &[three, two]);
    let out = b.tensor(F32, None, &[six]);
    let x = b.input(a, 0);
    let r = b.op("roll", a, 0x101, &[x]);
    let y = b.op("transpose", t, 1, &[r]);
    let z = b.op("reshape", out, 0, &[y]);
    b.region(&[], &[z]);
    expect(
        b,
        "78a4db9006aedf28837d555847a52086a2874b276662c3e81e7a44b6d1719447",
    );
}
#[test]
fn affine() {
    let mut b = Builder::default();
    let i = b.literal(1);
    let k = b.literal(3);
    let j = b.literal(2);
    let a = b.tensor(F32, None, &[i, k]);
    let m = b.tensor(F32, None, &[k, j]);
    let z = b.tensor(F32, None, &[i, j]);
    let x = b.input(a, 0);
    let w = b.op("weight", m, 0, &[]);
    let bias = b.op("weight", z, 1, &[]);
    let y = b.op("matmul", z, 0, &[x, w, bias]);
    b.region(&[], &[y]);
    expect(
        b,
        "55e046fbb151529fc6ab9e12bb6aff213164c8d08d41b2fb8dcbcb57d671d07d",
    );
}

#[test]
fn rms() {
    let mut b = Builder::default();
    let k = b.literal(4);
    let a = b.tensor(F32, None, &[k]);
    let s = b.tensor(F32, None, &[]);
    let x = b.op("param", a, 0, &[]);
    let xx = b.op("square", a, 0, &[x]);
    let zero = b.op("const", s, 0, &[]);
    let sum = b.op("reduce_sum", s, 1, &[xx, zero]);
    let four = b.op("const", s, 4f32.to_bits(), &[]);
    let avg = b.op("div", s, 0, &[sum, four]);
    let root = b.op("sqrt", s, 0, &[avg]);
    let denom = b.op("broadcast", a, 1, &[root]);
    let y = b.op("div", a, 0, &[x, denom]);
    b.region(&[a], &[y]);
    expect(
        b,
        "feffe4420cb73b3b034e4bc6c71037fd7f73227c5001d5f7684f90318a31f5df",
    );
}

#[test]
fn squared_error() {
    let mut b = Builder::default();
    let t = b.variable("T");
    let k = b.literal(2);
    let a = b.tensor(F32, None, &[t, k]);
    let x = b.op("param", a, 0, &[]);
    let target = b.op("param", a, 1, &[]);
    let stopped = b.op("stop_gradient", a, 0, &[target]);
    let d = b.op("sub", a, 0, &[x, stopped]);
    let y = b.op("square", a, 0, &[d]);
    b.region(&[a, a], &[y]);
    expect(
        b,
        "6606e4370e230984a31e19b396b2b64314c9d5499ab5112625e7f998a99979ee",
    );
}
