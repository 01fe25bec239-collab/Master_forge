use mf_air::*;

#[test]
fn new_ordered_sum() {
    // New capture from the original encoder. Each line is a digest and its full input.
    let mut b = AirBuilder::new();
    let ty = Type::f32([Dim::Lit(1)]);
    let x = b.op(Op::builtin("input", ty.clone(), 1), &[]);
    let y = b.op(Op::builtin("input", ty.clone(), 2), &[]);
    let sum = b.op(Op::builtin("add", ty, 0), &[x, y]);
    let encoded = b.encode(sum).unwrap();
    let actual = encoded
        .iter()
        .map(|record| {
            let bytes: String = record.bytes.iter().map(|v| format!("{v:02x}")).collect();
            format!("{} {bytes}\n", record.digest())
        })
        .collect::<String>();
    assert_eq!(actual, include_str!("data/new-sum.txt"));
}
