use mf_air::*;
fn constant(decoy: bool, bits: u32) -> Reader {
    let mut b = AirBuilder::new();
    let op = Op::builtin("const", Type::f32([]), bits);
    if decoy {
        b.op(Op::builtin("input", Type::f32([]), 1), &[]);
    }
    let x = b.op(op, &[]);
    let r = b.region(&[], &[x]);
    let mut a = Arena::default();
    let id = a.intern(&b, r).unwrap();
    a.read(id).unwrap()
}
#[test]
fn stable_text_keeps_raw_bits() {
    let x = constant(false, 0xff800001);
    assert_eq!(x.text(), constant(true, 0xff800001).text());
    assert!(x.text().contains("0xff800001"));
    assert_ne!(
        constant(false, 0).text(),
        constant(false, 0x80000000).text()
    );
    assert_eq!(x.views().len(), 2);
    assert_eq!(x.views().last().unwrap().operands, &[0]);
    assert!(x.views().next().unwrap().children.is_empty());
}
#[test]
fn inspect_verified_segment() {
    let mut b = AirBuilder::new();
    let op = Op::builtin("const", Type::f32([]), 0);
    let id = b.op(op.clone(), &[]);
    let bytes = b.encode_segment(id).unwrap();
    let storage = mf_types::ObjectType::AIR_SEGMENT.id_of(&bytes);
    let r = inspection::history(
        &bytes,
        storage,
        &[op.def],
        Limits {
            bytes: bytes.len(),
            items: 4,
            nodes: 1,
            depth: 1,
        },
    )
    .unwrap();
    inspection::validate(&r).unwrap();
    assert_eq!(inspection::digest(&r), b.ordered(id));
}
