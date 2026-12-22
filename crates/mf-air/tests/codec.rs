use mf_air::*;
use mf_types::ObjectType;
const LIMIT: Limits = Limits {
    bytes: 65536,
    nodes: 64,
    items: 128,
    depth: 8,
};
fn locked(definitions: &[Definition]) -> Vec<registry::Entry> {
    let rows = definitions.iter().cloned();
    rows.map(|d| registry::Entry::record(d).unwrap()).collect()
}
fn graph() -> (AirBuilder, Vec<Definition>) {
    let ty = Type::f32([]);
    let mut b = AirBuilder::new();
    let input = Op::builtin("input", ty.clone(), 0);
    let add = Op::builtin("add", ty, 0);
    let x = b.op(input.clone(), &[]);
    let y = b.op(add.clone(), &[x, x]);
    b.region(&[], &[y]);
    (b, vec![input.def, add.def])
}
#[test]
fn pinned_single_field_mutants() {
    let (b, lock) = graph();
    for text in [
        include_str!("data/commutative-only.txt"),
        include_str!("data/numerics-only.txt"),
    ] {
        let mut changed = b.clone();
        let mut candidate = lock[1].clone();
        let mut lines = text.lines().skip(1);
        let base: Vec<_> = lines.next().unwrap().split('|').collect();
        let fields: Vec<_> = lines.next().unwrap().split('|').collect();
        assert_eq!(base[..7], fields[..7]);
        assert_eq!(base[7..], ["elementwise", "0,1"]);
        assert_eq!(fields.iter().zip(&base).filter(|(a, b)| a != b).count(), 1);
        if fields[7] == "opaque" {
            candidate.numerics = Numerics::Opaque
        }
        if fields[8] == "none" {
            candidate.commutative_operands.clear()
        }
        assert_eq!(candidate.meaning(), lock[1].meaning());
        assert_eq!(lock[1].check_registration(&candidate), Err(Error::Binding));
        assert_eq!(candidate.check_reuse(Some(&lock[1])), Err(Error::Binding));
        assert!(candidate.check_reuse(None).is_err());
        let mut row = b.rows()[1].clone();
        let Kind::Op(op) = &mut row.kind else {
            unreachable!()
        };
        op.def = candidate;
        let n = changed.push(row);
        let r = changed.region(&[], &[n]);
        assert_eq!(changed.ordered(r), b.ordered(2));
        let corrupt = changed.encode_segment(r).unwrap();
        assert_eq!(
            decode(
                &corrupt,
                ObjectType::AIR_SEGMENT.id_of(&corrupt),
                &locked(&lock),
                LIMIT
            ),
            Err(Error::Binding)
        );
    }
}
#[test]
fn corrupt_input_never_publishes() {
    let (b, lock) = graph();
    let lock = locked(&lock);
    let bytes = b.encode_segment(2).unwrap();
    let id = ObjectType::AIR_SEGMENT.id_of(&bytes);
    assert_eq!(decode(&bytes, id, &lock, LIMIT), Ok(b.clone()));
    assert!(decode(&bytes, id, &[], LIMIT).is_err());
    assert!(decode(&bytes, id, &lock, Limits { depth: 2, ..LIMIT }).is_err());
    let mut arena = Arena::default();
    assert!(
        arena
            .load(&bytes, ObjectType::BLOB.id_of(&bytes), &lock, LIMIT)
            .is_err()
    );
    assert_eq!(arena.node_count(), 0);
    for n in 0..bytes.len() {
        let mut damaged = bytes.clone();
        damaged[n] ^= 1;
        assert!(arena.load(&damaged, id, &lock, LIMIT).is_err());
        assert_eq!(arena.node_count(), 0);
        let short = &bytes[..n];
        assert!(decode(short, ObjectType::AIR_SEGMENT.id_of(short), &lock, LIMIT).is_err());
    }
    let mut extra = bytes.clone();
    extra.push(0);
    assert!(decode(&extra, ObjectType::AIR_SEGMENT.id_of(&extra), &lock, LIMIT).is_err());
    let root = arena.load(&bytes, id, &lock, LIMIT).unwrap();
    assert_eq!(arena.root(arena.se_root(root).unwrap()), Ok(Some(root)));
    assert_eq!(arena.root(arena.nc_view(root).unwrap()), Ok(None));
}

#[test]
fn reuse_checks_the_resident_binding() {
    let (b, lock) = graph();
    let mut arena = Arena::default();
    arena.intern(&b, 2).unwrap();
    let before = arena.node_count();
    for field in 0..2 {
        let mut changed = b.clone();
        let mut row = b.rows()[1].clone();
        let Kind::Op(op) = &mut row.kind else {
            unreachable!()
        };
        if field == 0 {
            op.def.numerics = Numerics::Opaque
        } else {
            op.def.commutative_operands.clear()
        }
        assert_eq!(op.def.meaning(), lock[1].meaning());
        let n = changed.push(row);
        let r = changed.region(&[], &[n]);
        assert_eq!(arena.intern(&changed, r), Err(Error::Binding));
        assert_eq!(before, arena.node_count());
    }
}

#[test]
fn payload_observer_cannot_claim_to_respect_nan() {
    let mut b = AirBuilder::new();
    let p = b.op(Op::builtin("param", Type::f32([]), 0), &[]);
    let y = b.op(Op::builtin("bitcast", Type::f32([]), 0), &[p]);
    let r = b.region(&[Type::f32([])], &[y]);
    let mut d = Op::builtin("reference", Type::f32([]), 0).def;
    d.reference = *b.ordered(r).unwrap().as_bytes();
    assert_eq!(d.check_reference(&b, r), Err(Error::Binding));
    d.respects_nan = false;
    assert_eq!(d.check_reference(&b, r), Ok(()));
    d.reference[0] ^= 1;
    assert_eq!(d.check_reference(&b, r), Err(Error::Binding));
}
#[test]
fn changed_meaning_same_version() {
    let (b, _) = graph();
    let mut arena = Arena::default();
    arena.intern(&b, 2).unwrap();
    let mut next = b.clone();
    let mut row = b.rows()[1].clone();
    if let Kind::Op(op) = &mut row.kind {
        op.def.reference[0] ^= 1
    }
    let n = next.push(row);
    assert_eq!(arena.intern(&next, n), Err(Error::Binding));
}
#[test]
fn recomputed_storage_id_does_not_authorize_wrong_root_or_extra_row() {
    let mut b = AirBuilder::new();
    let op = Op::builtin("const", Type::f32([]), 0);
    let n = b.op(op.clone(), &[]);
    let bytes = b.encode_segment(n).unwrap();
    let decode_bytes = |bytes: &[u8]| {
        decode(
            bytes,
            ObjectType::AIR_SEGMENT.id_of(bytes),
            &locked(std::slice::from_ref(&op.def)),
            LIMIT,
        )
    };
    let mut wrong = bytes.clone();
    wrong[7] ^= 1;
    assert!(matches!(
        decode_bytes(&wrong),
        Err(Error::Decode {
            reason: "ordered identity mismatch",
            ..
        })
    ));
    let mut extra = bytes.clone();
    extra[39] = 2;
    extra.extend(&bytes[43..]);
    assert!(matches!(
        decode_bytes(&extra),
        Err(Error::Decode {
            reason: "noncanonical or surplus record",
            ..
        })
    ));
}
#[test]
fn signed_zero_roots() {
    let mut b = AirBuilder::new();
    let roots = [0, 1 << 31].map(|bits| {
        let n = b.op(Op::builtin("const", Type::f32([]), bits), &[]);
        b.ordered(n).unwrap()
    });
    assert_ne!(roots[0], roots[1]);
}
