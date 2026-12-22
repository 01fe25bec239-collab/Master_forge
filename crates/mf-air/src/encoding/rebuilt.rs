//! Structural projection of rebuilt research cases only. Pure f32 markers
//! stand in for guards, state attributes and effect edges. Compare derivative
//! assignments, not LR1 training digests. A separate research decoder checks
//! those digests and all twelve malformed categories, including invalid UTF-8
//! in the root name at byte 44 before translation. Local segments have no
//! such name field. These fixtures provide no original exchange bytes.
use super::*;
use mf_types::ObjectType;

#[derive(Debug, PartialEq)]
struct Identity {
    ordered: SemDigest,
    view: SemDigest,
    rules: Vec<[u8; 32]>,
}
fn identities(k: u32, order: u32, edit: usize) -> Identity {
    let (graph, root) = build(k, order, edit);
    // Both fields come from the same validation and walk used by nc_view.
    let records = graph.compute_all(root, true).unwrap();
    let last = records.last().unwrap();
    let ordered = SemDigest::from_bytes(last.ordered);
    let view = SemDigest::from_bytes(last.view);
    let rules: Vec<_> = graph
        .project(root)
        .unwrap()
        .rows()
        .iter()
        .filter_map(|r| r.derivative)
        .collect();
    if order == 0 && (edit == 17 || edit == 16) {
        let mut arena = Arena::default();
        let id = arena.intern(&graph, root).unwrap();
        assert_eq!(ordered, arena.se_root(id).unwrap());
        assert_eq!(view, arena.nc_view(id).unwrap());
        let reader = arena.read(id).unwrap();
        assert_eq!(rules.len(), 2);
        assert!(
            reader
                .views()
                .filter_map(|v| v.derivative)
                .eq(rules.iter().copied().map(MeaningDigest::from_bytes))
        );
    }
    Identity {
        ordered,
        view,
        rules,
    }
}
#[test]
fn rebuilt_edit_relations() {
    let mut counts = [0; 4];
    for seed in [11, 29, 47, 83, 101] {
        for i in 0..256 {
            let k = 256 * seed + i;
            let base = identities(k, 0, 17);
            for order in 1..=2 {
                assert_eq!(base, identities(k, order, 17));
            }
            counts[0] += 3;
            for edit in 0..17 {
                let changed = identities(k, 0, edit);
                assert_eq!(
                    base.ordered == changed.ordered,
                    edit >= 12,
                    "ordered k={k} edit={edit}"
                );
                assert_eq!(
                    base.view == changed.view,
                    edit >= 12,
                    "view k={k} edit={edit}"
                );
                assert_eq!(
                    base == changed,
                    (12..16).contains(&edit),
                    "training k={k} edit={edit}"
                );
                counts[if edit < 12 {
                    1
                } else if edit < 16 {
                    2
                } else {
                    3
                }] += 1;
            }
        }
    }
    assert_eq!(counts, [3840, 15360, 5120, 1280]);
}
// Control metadata is carried as a single exact word. Each structural
// operation fixes the kind of its result and the order of its input ports.
fn marker(name: &str, word: u32) -> Op {
    Op::new(
        Definition {
            name: format!("research.{name}"),
            external_outputs: Some(1),
            version: 1,
            rule: if name == "first_fault" {
                "(f32[])->(f32[]) elementwise"
            } else {
                "(f32[],f32[])->(f32[]) elementwise"
            }
            .into(),
            effect: "pure".into(),
            respects_nan: false,
            reference: *blake3::hash(name.as_bytes()).as_bytes(),
            numerics: Numerics::Opaque,
            commutative_operands: vec![],
        },
        Type::f32([]),
        [0, word],
    )
}
fn build(k: u32, order: u32, edit: usize) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let mut slot = [0; 129];
    let mut attrs = [0, 0, 1, 0, 0x7fc00001, k, k, 0, 0, 0, 0, 0, 0, 3, 1, 2, 0];
    // Signed zero, NaN payload, formal alias, child program, reset, floor,
    // untied read, fault order, success, trip bound, guard.
    if (1..=11).contains(&edit) {
        let (j, mask) = [
            (3, 1 << 31),
            (4, 3),
            (1, 1),
            (8, 1),
            (13, 1 << 24),
            (13, 1 << 16),
            (6, 1),
            (14, 3),
            (15, 4),
            (13, 1),
            (12, 1),
        ][edit - 1];
        attrs[j] ^= mask;
    }
    // Display name, canvas coordinates and lowering choice never enter the builder.
    let _source = (
        if edit == 12 { "alpha" } else { "root" },
        if edit == 13 { 7 } else { 0 },
        if edit == 15 { 2 } else { 0 },
    );
    if edit == 14 {
        b.op(Op::builtin("const", Type::f32([]), 7), &[]);
    }
    let mut leaves = [1, 2, 3, 4, 5, 6, 7, 8];
    match order {
        1 => leaves.reverse(),
        2 => leaves.sort_by_key(|&j| (j as u32 * 71 + k) % 131),
        _ => (),
    }
    for j in leaves {
        if order == 2 {
            b.op(Op::builtin("const", Type::f32([]), 7), &[]);
        }
        slot[j] = if j <= 6 {
            b.op(
                Op::builtin(
                    ["input", "const", "weight"][(j - 1) / 2],
                    Type::f32([]),
                    attrs[j],
                ),
                &[],
            )
        } else {
            let p = b.op(Op::builtin("param", Type::f32([]), 0), &[]);
            let y = if attrs[j] == 0 {
                p
            } else {
                b.op(Op::builtin("neg", Type::f32([]), 0), &[p])
            };
            b.region(&[Type::f32([])], &[y])
        };
    }
    let mut args = [slot[1], slot[2]];
    if edit == 0 {
        args.reverse()
    }
    slot[9] = b.op(Op::builtin("sub", Type::f32([]), 0), &args);
    for j in if order == 1 { [11, 10] } else { [10, 11] } {
        slot[j] = b.apply(
            Op::builtin("call", Type::f32([]), 0),
            &[slot[j - 3]],
            &[slot[j - 5]],
        );
        b.bind(
            slot[j],
            if (j == 10) ^ (edit == 16) {
                [b'I'; 32]
            } else {
                [b'Z'; 32]
            },
        )
        .unwrap();
    }
    slot[12] = b.op(marker("compare", attrs[12]), &[slot[9], slot[4]]);
    slot[13] = b.op(marker("bounded_state", attrs[13]), &[slot[12], slot[10]]);
    slot[14] = b.op(marker("first_fault", attrs[14]), &[slot[3]]);
    slot[15] = b.op(marker("fault", attrs[15]), &[slot[14], slot[13]]);
    slot[16] = b.op(marker("exit", 0), &[slot[15], slot[11]]);
    let last = 16 + (k % 113) as usize;
    for j in 17..=last {
        let data = if j % 2 == 1 { 5 } else { 13 };
        slot[j] = b.op(marker("assert", k + j as u32), &[slot[j - 1], slot[data]]);
    }
    (b, slot[last])
}

#[test]
fn rebuilt_malformed_categories() {
    let (mut graph, root) = build(2816, 0, 17);
    let data = graph.encode_segment(root).unwrap();
    let mut defs = vec![];
    for row in graph.rows() {
        if let Kind::Op(op) = &row.kind
            && !defs.contains(&op.def)
        {
            defs.push(op.def.clone())
        }
    }
    let open = |v: &[u8], lock: &[Definition], cap| {
        let rows = lock.iter().cloned().map(registry::Entry::record);
        let lock = rows.collect::<Result<Vec<_>, _>>()?;
        decode(
            v,
            ObjectType::AIR_SEGMENT.id_of(v),
            &lock,
            Limits {
                bytes: cap,
                nodes: 128,
                items: 4096,
                depth: 128,
            },
        )
    };
    let cap = data.len() + 1;
    open(&data, &defs, cap).unwrap();
    let reason = |v: &[u8], lock: &[Definition]| match open(v, lock, cap) {
        Err(Error::Decode { reason, .. }) => reason,
        other => panic!("unexpected result {:?}", other.err()),
    };
    // Unknown profile, unknown required record, bad length and unknown meaning.
    for (at, expected) in [(6, "unknown segment version"), (43, "unknown row kind")] {
        let mut v = data.clone();
        v[at] = 255;
        assert_eq!(reason(&v, &defs), expected);
    }
    let mut v = data.clone();
    v[39] = 255;
    assert_eq!(open(&v, &defs, cap), Err(Error::Limit));
    assert_eq!(
        open(&data, &[], cap),
        Err(Error::UnknownOperation("const version 1".into()))
    );
    let mut duplicate = defs.clone();
    duplicate.push(defs[0].clone());
    assert_eq!(reason(&data, &duplicate), "duplicate operation binding");
    let mut cycle = data.clone();
    let n = u32::from_le_bytes(data[39..43].try_into().unwrap());
    cycle[data.len() - 4..].copy_from_slice(&(n - 1).to_le_bytes());
    assert_eq!(reason(&cycle, &defs), "cyclic or dangling link");
    let mut trailing = data.clone();
    trailing.push(1);
    assert_eq!(reason(&trailing, &defs), "trailing bytes");
    assert_eq!(reason(&[], &defs), "truncated field");
    assert_eq!(open(&data, &defs, data.len() - 1), Err(Error::Limit));
    // Explicit output port and token constraints belong to typed validation.
    let tuple = graph.op(
        Op::builtin("tuple", Type::Tuple(vec![Type::f32([])]), 0),
        &[root],
    );
    let mut wrong = graph.clone();
    let output = wrong.op(Op::builtin("proj", Type::f32([]), 1), &[tuple]);
    assert!(matches!(
        wrong.validate(output),
        Err(Error::Invalid(
            "match operand types, arity and result ports"
        ))
    ));
    let mut fault = Op::builtin("fault", Type::Token("strict".into()), 0);
    fault.def.effect = "visible(strict)".into();
    let missing_predecessor = graph.op(fault, &[root]);
    assert_eq!(
        graph.validate(missing_predecessor),
        Err(Error::Invalid("thread the declared visible channel"))
    );
}
