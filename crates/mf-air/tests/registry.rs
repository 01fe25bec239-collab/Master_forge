use mf_air::{registry::*, *};

#[test]
fn inventory_and_rebinding() {
    let source = include_str!("../../../schemas/inventory/v1.toml");
    let mut seen = std::collections::BTreeSet::new();
    for section in source.split("\n[[op]]\n").skip(1) {
        let fields: std::collections::BTreeMap<_, _> = section
            .lines()
            .filter_map(|s| s.split_once(" = "))
            .map(|(k, v)| (k, v.trim_matches('"')))
            .collect();
        let name = fields["name"];
        assert!(seen.insert(name));
        let op = entry(name, 1).unwrap();
        assert_eq!(op.meaning, fields["meaning"]);
        assert_eq!(op.ports, fields["ports"]);
        assert_eq!(op.derivative, fields["derivative"]);
        assert_eq!(op.setting, fields["setting"]);
        assert_eq!(op.reference, fields["reference"] == "true");
        assert!(!op.cost.is_empty());
        assert_eq!(register(op), Ok(()));
        for mutate in [
            |o: &mut Entry| o.definition.rule.clear(),
            |o: &mut Entry| o.definition.effect.clear(),
            |o: &mut Entry| o.meaning = "",
            |o: &mut Entry| o.definition.reference[0] ^= 1,
            |o: &mut Entry| o.derivative = "unknown",
            |o: &mut Entry| o.definition.numerics = Numerics::Opaque,
            |o: &mut Entry| o.definition.commutative_operands.push((3, 4)),
        ] {
            let mut candidate = op.clone();
            mutate(&mut candidate);
            assert_eq!(register(&candidate), Err(Error::Binding), "{name}");
        }
    }
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        names().collect::<Vec<_>>()
    );
}

fn validate(name: &str, words: [u32; 2], args: &[&[u32]], result: &[u32]) -> Result<(), Error> {
    let mut g = AirBuilder::new();
    let t = |v: &[u32]| Type::f32(v.iter().copied().map(Dim::Lit).collect::<Vec<_>>());
    let inputs = args
        .iter()
        .enumerate()
        .map(|(i, d)| g.op(Op::builtin("input", t(d), i as u32), &[]))
        .collect::<Vec<_>>();
    let op = Op::new(lookup(name, 1).unwrap().clone(), t(result), words);
    let y = g.op(op, &inputs);
    let root = g.region(&[], &[y]);
    g.validate(root)
}
#[test]
fn settings_before_operands() {
    for name in [
        "sqrt",
        "exp",
        "reshape",
        "convert",
        "stop_gradient",
        "matmul",
    ] {
        assert_eq!(
            validate(name, [1, 0], &[], &[]),
            Err(Error::Invalid("SettingInvalid"))
        );
    }
    for name in ["roll", "reduce_sum", "reduce_max", "transpose", "broadcast"] {
        assert_eq!(
            validate(name, [0, 1], &[], &[]),
            Err(Error::Invalid("SettingInvalid"))
        );
    }
    for (name, w, x, y, reason) in [
        ("transpose", 0, &[2, 3][..], &[3, 2][..], "NotPermutation"),
        ("transpose", 257, &[2, 3], &[3, 2], "SettingInvalid"),
        ("reshape", 0, &[2, 3], &[5], "ElementCount"),
        ("broadcast", 8, &[2], &[2, 2], "SettingInvalid"),
        ("broadcast", 65536, &[2], &[3], "ShapeMismatch"),
        ("reduce_max", 1, &[0], &[], "EmptyAxis"),
        ("reduce_max", 2, &[2], &[], "AxisMissing"),
        ("roll", 1, &[2], &[2], "AxisMissing"),
        ("roll", 0, &[0], &[0], "EmptyAxis"),
    ] {
        assert_eq!(validate(name, [w, 0], &[x], y), Err(Error::Invalid(reason)));
    }
}

#[test]
fn no_unbound_setting_or_wide_literal() {
    assert_eq!(
        validate("add", [1, 0], &[], &[]),
        Err(Error::Invalid("SettingInvalid"))
    );
    let mut g = AirBuilder::new();
    let y = g.op(
        Op::builtin(
            "const",
            Type::Scalar(Precision {
                requested: DType::F64,
                floor: None,
                unit: None,
            }),
            0,
        ),
        &[],
    );
    assert_eq!(g.validate(y), Err(Error::Invalid("SettingInvalid")));
}

#[test]
fn every_selection_is_bound_to_both_formats() {
    use DType::*;
    let formats = [F8E4M3, F8E5M2, F16, BF16, F32, F64];
    for (request, row) in formats.into_iter().zip([
        [F8E4M3, F32, F16, BF16, F32, F64],
        [F32, F8E5M2, F16, BF16, F32, F64],
        [F16, F16, F16, F32, F32, F64],
        [BF16, BF16, F32, BF16, F32, F64],
        [F32, F32, F32, F32, F32, F64],
        [F64; 6],
    ]) {
        for (floor, expected) in formats.into_iter().zip(row) {
            let selection = Precision {
                requested: request,
                floor: Some(floor),
                unit: None,
            }
            .selection()
            .unwrap();
            assert_eq!(
                (selection.request, selection.floor, selection.selected),
                (request, Some(floor), expected)
            );
            assert_eq!(selection.promoted(), request != expected);
            for lowered in formats {
                assert_eq!(
                    selection.check_lowering(lowered).is_ok(),
                    lowered == expected
                );
            }
        }
    }
    assert!(
        Precision {
            requested: U64,
            floor: Some(F32),
            unit: None
        }
        .selection()
        .is_err()
    );
}

#[test]
fn project_only_reachable_dependencies() {
    let mut b = AirBuilder::new();
    let t = Type::f32([]);
    let x = b.op(Op::builtin("input", t.clone(), 0), &[]);
    b.op(Op::builtin("square", t.clone(), 0), &[x]);
    let y = b.op(Op::builtin("add", t, 0), &[x, x]);
    let root = b.region(&[], &[y]);
    let deps = b.dependencies(root).unwrap();
    assert_eq!(deps.len(), 2);
    for name in ["input", "add"] {
        assert_eq!(deps.get(&(name.into(), 1)), entry(name, 1));
    }
}

#[test]
fn a_flow_only_change_is_a_different_dependency() {
    let mut b = AirBuilder::new();
    let t = Type::f32([Dim::Lit(3)]);
    let x = b.op(Op::builtin("input", t.clone(), 0), &[]);
    let def = lookup("roll", 1).unwrap().clone();
    let y = b.op(Op::new(def, t, [256, 0]), &[x]);
    let root = b.region(&[], &[y]);
    let used = b.dependencies(root).unwrap();
    let roll = &used[&("roll".into(), 1)];
    assert_eq!(roll.flow, InfoFlow::Global);
    assert_eq!(Some(roll), entry("roll", 1));

    // The bytes and the ordered digest do not depend on the flow column. Only
    // the recorded projection can tell two such builds apart.
    let bytes = b.encode_segment(root).unwrap();
    let id = mf_types::ObjectType::AIR_SEGMENT.id_of(&bytes);
    let limits = Limits {
        bytes: bytes.len(),
        nodes: 8,
        items: 64,
        depth: 8,
    };
    let open = |lock: &[Entry]| inspection::decode(&bytes, id, lock, limits);
    let reader = open(&inspection::lock()).unwrap();
    assert_eq!(inspection::digest(&reader), b.ordered(root));
    let recorded: Vec<Entry> = used.values().cloned().collect();
    assert!(open(&recorded).is_ok());
    let changed: Vec<Entry> = recorded
        .iter()
        .cloned()
        .map(|mut e| {
            if e.definition.name == "roll" {
                e.flow = InfoFlow::Tokenwise;
            }
            e
        })
        .collect();
    assert_ne!(changed, recorded);
    assert_eq!(open(&changed).err(), Some(Error::Binding));
    assert_eq!(
        decode(&bytes, id, &changed, limits).err(),
        Some(Error::Binding)
    );
    assert_eq!(
        Arena::default().load(&bytes, id, &changed, limits),
        Err(Error::Binding)
    );
    // The definitions alone still open the old bytes for inspection.
    let definitions: Vec<_> = changed.iter().map(|e| e.definition.clone()).collect();
    let old = inspection::history(&bytes, id, &definitions, limits).unwrap();
    assert_eq!(inspection::digest(&old), b.ordered(root));

    // A change to a row the design does not use leaves it open for reuse.
    for edit in [
        |e: &mut Entry| e.flow = InfoFlow::Global,
        |e: &mut Entry| e.meaning = "another meaning",
        |e: &mut Entry| e.definition.reference[0] ^= 1,
        |e: &mut Entry| e.definition.name = "later".into(),
    ] {
        let mut whole = inspection::lock();
        let other = whole
            .iter_mut()
            .find(|e| e.definition.name == "exp")
            .unwrap();
        edit(other);
        let reader = open(&whole).unwrap();
        assert_eq!(inspection::digest(&reader), b.ordered(root));
        assert!(Arena::default().load(&bytes, id, &whole, limits).is_ok());
    }
    assert_eq!(changed.iter().try_for_each(register), Err(Error::Binding));
}

/// Each path that opens the bytes names the operation which its lock lacks. An
/// operation from outside the inventory has only its meaning in the bytes.
#[test]
fn a_lock_without_the_operation_names_it() {
    let mut b = AirBuilder::new();
    let t = Type::f32([]);
    let x = b.op(Op::builtin("input", t.clone(), 0), &[]);
    let mut leaf = Op::builtin("example.rule", t.clone(), 0);
    leaf.external = true;
    leaf.def.external_outputs = Some(1);
    leaf.def.rule = "(f32[])->(f32[]) elementwise".into();
    let meaning = leaf.def.meaning().to_string();
    let y = b.op(leaf, &[x]);
    let y = b.op(Op::builtin("neg", t, 0), &[y]);
    let root = b.region(&[], &[y]);
    let bytes = b.encode_segment(root).unwrap();
    let id = mf_types::ObjectType::AIR_SEGMENT.id_of(&bytes);
    let limits = Limits {
        bytes: bytes.len(),
        nodes: 8,
        items: 64,
        depth: 8,
    };
    let lock: Vec<Entry> = b.dependencies(root).unwrap().into_values().collect();
    assert!(decode(&bytes, id, &lock, limits).is_ok());
    for (name, text) in [
        ("neg", "neg version 1"),
        ("input", "input version 1"),
        ("example.rule", &meaning),
    ] {
        let lock: Vec<_> = lock
            .iter()
            .filter(|e| e.definition.name != name)
            .cloned()
            .collect();
        let definitions: Vec<_> = lock.iter().map(|e| e.definition.clone()).collect();
        for error in [
            decode(&bytes, id, &lock, limits).unwrap_err(),
            Arena::default()
                .load(&bytes, id, &lock, limits)
                .unwrap_err(),
            inspection::decode(&bytes, id, &lock, limits).unwrap_err(),
            inspection::history(&bytes, id, &definitions, limits).unwrap_err(),
        ] {
            let message = error.to_string();
            assert!(message.contains(text), "{name}: {message}");
        }
    }
}

#[test]
fn numeric_conversion_preserves_unit() {
    use DType::*;
    let ty = |requested, unit: &str| {
        Type::Scalar(Precision {
            requested,
            floor: None,
            unit: Some(unit.into()),
        })
    };
    for (a, b, u, ok) in [
        (F32, Bool, "m", false),
        (Bool, U32, "m", false),
        (F32, F32, "s", false),
        (F32, U32, "m", true),
    ] {
        let mut g = AirBuilder::new();
        let x = g.op(Op::builtin("input", ty(a, "m"), 0), &[]);
        let y = g.op(
            Op::new(lookup("convert", 1).unwrap().clone(), ty(b, u), [0, 0]),
            &[x],
        );
        assert_eq!(g.validate(y).is_ok(), ok);
    }
}
#[test]
fn forged_selection_and_overlapping_broadcast() {
    use DType::*;
    assert!(
        Selection {
            request: F16,
            floor: Some(F32),
            selected: F16
        }
        .check_lowering(F32)
        .is_err()
    );
    assert_eq!(
        validate("broadcast", [1 | (1 << 16), 0], &[&[]], &[2]),
        Err(Error::Invalid("SettingInvalid"))
    );
}

#[test]
fn pruning_preserves_possible_axis_failures_and_used_roots() {
    for (name, word, expected) in [
        (
            "roll",
            256,
            "abc871c08b67d8759ac77680cb9c3c78d552a72da023f8afa1b813c16e4e4a17",
        ),
        (
            "reduce_max",
            1,
            "abea937b73d89394ae63c279c0b8700c6791e1323be61cbbcda19afef59de8de",
        ),
    ] {
        for length in [Dim::Var("T".into()), Dim::Lit(0), Dim::Lit(3)] {
            let mut g = AirBuilder::new();
            let t = Type::f32([length.clone()]);
            let x = g.op(Op::builtin("input", t.clone(), 0), &[]);
            let before = g.region(&[], &[x]);
            let primal = g.ordered(before).unwrap();
            let result = if name == "roll" { t } else { Type::f32([]) };
            let y = g.op(
                Op::new(lookup(name, 1).unwrap().clone(), result, [word, 0]),
                &[x],
            );
            let root = g.region(&[], &[y]);
            if matches!(length, Dim::Var(_)) {
                assert_eq!(g.ordered(root).unwrap().to_string(), expected);
            }
            if length == Dim::Lit(3) {
                assert_eq!(g.ordered(before).unwrap(), primal);
            } else {
                assert_eq!(
                    g.ordered(before),
                    Err(Error::Invalid(
                        "return the terminal dependency of each mandatory effect"
                    ))
                );
                assert!(Arena::default().intern(&g, before).is_err());
            }
        }
    }
}

#[test]
fn an_unused_checked_integer_row_is_refused_by_its_real_entry() {
    let scalar = |requested| {
        Type::Scalar(Precision {
            requested,
            floor: None,
            unit: None,
        })
    };
    for (name, inputs) in [
        ("add", 2),
        ("sub", 2),
        ("mul", 2),
        ("neg", 1),
        ("square", 1),
    ] {
        for (dtype, integer) in [(DType::I32, true), (DType::U8, true), (DType::F32, false)] {
            let mut g = AirBuilder::new();
            let t = scalar(dtype);
            let x = g.op(Op::builtin("input", t.clone(), 0), &[]);
            let before = g.region(&[], &[x]);
            let alone = Arena::default().intern(&g, before);
            assert!(alone.is_ok());
            let def = lookup(name, 1).unwrap().clone();
            let y = g.op(Op::new(def, t, [0, 0]), &vec![x; inputs]);
            let result = Arena::default().intern(&g, before);
            if integer {
                assert_eq!(
                    result,
                    Err(Error::Invalid(
                        "return the terminal dependency of each mandatory effect"
                    )),
                    "{name}"
                );
            } else {
                assert_eq!(result, alone, "{name}");
            }
            // The same row in use is accepted for every element type.
            let used = g.region(&[], &[y]);
            assert!(Arena::default().intern(&g, used).is_ok(), "{name}");
        }
    }
}
