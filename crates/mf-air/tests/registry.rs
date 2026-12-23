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
            // No root reads the new row yet.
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
            // Another root does, and this design has the root that it has alone.
            let root = g.region(&[], &[y]);
            if matches!(length, Dim::Var(_)) {
                assert_eq!(g.ordered(root).unwrap().to_string(), expected);
            }
            if g.validate(root).is_ok() {
                assert_eq!(g.ordered(before).unwrap(), primal);
            } else {
                assert_eq!(length, Dim::Lit(0));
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

/// Only a well-formed row that cannot fail may be dropped (3401, 3409).
#[test]
fn an_unused_row_meets_the_same_rules_as_a_used_one() {
    let f = |n| Type::f32([Dim::Lit(n)]);
    let flags = Type::Tensor(
        match Type::boolean() {
            Type::Scalar(p) => p,
            _ => unreachable!(),
        },
        vec![Dim::Lit(2)],
    );
    let new = |name: &str, ty: Type, word| Op::new(lookup(name, 1).unwrap().clone(), ty, word);
    let key = Type::Key("threefry2x32".into(), 1);
    // The design in use is always the same, so its root is too.
    let start = || {
        let mut g = AirBuilder::new();
        let x = g.op(Op::builtin("input", f(2), 0), &[]);
        let root = g.region(&[], &[x]);
        (g, x, root)
    };
    let (g, _, root) = start();
    let alone = g.ordered(root).unwrap();
    type Add<'a> = &'a dyn Fn(&mut AirBuilder, usize);
    let called = |g: &mut AirBuilder, x: usize, body: usize, ty: Type| {
        g.apply(new("call", ty, [0, 0]), &[body], &[x]);
    };
    let cases: [(&str, bool, Add); 13] = [
        ("a sum", true, &|g, x| {
            g.op(new("add", f(2), [0, 0]), &[x, x]);
        }),
        ("a sum of another shape", false, &|g, x| {
            g.op(new("add", f(3), [0, 0]), &[x, x]);
        }),
        ("a comparison", true, &|g, x| {
            g.op(new("lt", flags.clone(), [0, 0]), &[x, x]);
        }),
        ("a comparison of another shape", false, &|g, x| {
            g.op(new("lt", f(3), [0, 0]), &[x, x]);
        }),
        ("a missing operand", false, &|g, x| {
            g.op(new("neg", f(2), [0, 0]), &[x + 100]);
        }),
        ("a stray setting word", false, &|g, x| {
            g.op(new("neg", f(2), [0, 7]), &[x]);
        }),
        ("read by an unused row", false, &|g, x| {
            let y = g.op(new("neg", f(3), [0, 0]), &[x]);
            g.op(new("neg", f(3), [0, 0]), &[y]);
        }),
        ("a call", true, &|g, x| {
            let p = g.op(Op::builtin("param", f(2), 0), &[]);
            let y = g.op(new("neg", f(2), [0, 0]), &[p]);
            let body = g.region(&[f(2)], &[y]);
            called(g, x, body, f(2));
        }),
        ("a call with another result", false, &|g, x| {
            let p = g.op(Op::builtin("param", f(2), 0), &[]);
            let body = g.region(&[f(2)], &[p]);
            called(g, x, body, f(3));
        }),
        ("a wrong type in a called region", false, &|g, x| {
            let p = g.op(Op::builtin("param", f(2), 0), &[]);
            let y = g.op(new("neg", f(3), [0, 0]), &[p]);
            let body = g.region(&[f(2)], &[y]);
            called(g, x, body, f(3));
        }),
        ("an open region", false, &|g, x| {
            let free = g.op(Op::builtin("input", f(2), 1), &[]);
            let body = g.region(&[f(2)], &[free]);
            called(g, x, body, f(2));
        }),
        ("a key used twice in a called region", false, &|g, _| {
            let k = g.op(Op::builtin("input", key.clone(), 1), &[]);
            let p = g.op(Op::builtin("param", key.clone(), 0), &[]);
            let i = Type::Scalar(Precision {
                requested: DType::U32,
                floor: None,
                unit: None,
            });
            let i = g.op(Op::builtin("const", i, 0), &[]);
            let a = g.op(new("fold_in", key.clone(), [0, 0]), &[p, i]);
            let b = g.op(new("fold_in", key.clone(), [0, 0]), &[p, i]);
            let body = g.region(std::slice::from_ref(&key), &[a, b]);
            called(g, k, body, Type::Tuple(vec![key.clone(); 2]));
        }),
        ("another design in the same builder", true, &|g, x| {
            let y = g.op(new("neg", f(2), [0, 0]), &[x]);
            g.region(&[], &[y]);
        }),
    ];
    let mut wrong = vec![];
    for (name, accepted, add) in cases {
        let (mut g, x, root) = start();
        add(&mut g, x);
        let (valid, ordered) = (g.validate(root), g.ordered(root));
        let interned = Arena::default().intern(&g, root);
        if [valid.is_ok(), ordered.is_ok(), interned.is_ok()] != [accepted; 3]
            || accepted && ordered != Ok(alone)
        {
            wrong.push(format!("{name}: {valid:?} {ordered:?} {interned:?}"))
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A call that nobody reads is a possible fault of its own (3409), also when
/// another operation in use names the same region. The answer does not depend on
/// who shares the region.
#[test]
fn an_unused_call_may_not_hide_a_fault_in_a_shared_region() {
    let int = |dims: &[u32]| {
        let p = Precision {
            requested: DType::I32,
            floor: None,
            unit: None,
        };
        Type::Tensor(p, dims.iter().copied().map(Dim::Lit).collect())
    };
    let new = |name: &str, ty: Type| Op::new(lookup(name, 1).unwrap().clone(), ty, [0, 0]);
    for (body, nested, accepted) in [
        ("neg", false, false),
        ("neg", true, false),
        ("stop_gradient", false, true),
        ("stop_gradient", true, true),
    ] {
        for shared in [false, true] {
            let mut g = AirBuilder::new();
            let x = g.op(Op::builtin("input", int(&[2]), 0), &[]);
            let region = |g: &mut AirBuilder| {
                let p = g.op(Op::builtin("param", int(&[2]), 0), &[]);
                let y = g.op(new(body, int(&[2])), &[p]);
                let inner = g.region(&[int(&[2])], &[y]);
                if !nested {
                    return inner;
                }
                let y = g.apply(new("call", int(&[2])), &[inner], &[p]);
                g.region(&[int(&[2])], &[y])
            };
            let used = region(&mut g);
            let other = if shared { used } else { region(&mut g) };
            let y = g.apply(new("call", int(&[2])), &[used], &[x]);
            g.apply(new("call", int(&[2])), &[other], &[y]);
            let root = g.region(&[], &[y]);
            let expected = if accepted {
                Ok(())
            } else {
                Err(Error::Invalid(
                    "return the terminal dependency of each mandatory effect",
                ))
            };
            let case = format!("{body}, nested {nested}, shared {shared}");
            assert_eq!(g.validate(root), expected, "{case}");
        }
    }
}

/// The reference has the same limit. A tuple, a state and a shape each add one
/// level to the value inside.
#[test]
fn a_tuple_has_at_most_64_levels() {
    let key = Type::Key("threefry2x32".into(), 1);
    let scalar = match Type::f32([]) {
        Type::Tensor(p, _) => Type::Scalar(p),
        _ => unreachable!(),
    };
    for (leaf, most) in [(scalar, 63), (key, 63), (Type::f32([Dim::Lit(2)]), 62)] {
        for (levels, accepted) in [(most, true), (most + 1, false)] {
            let mut g = AirBuilder::new();
            let mut ty = leaf.clone();
            let mut y = g.op(Op::builtin("input", ty.clone(), 0), &[]);
            for _ in 0..levels {
                ty = Type::Tuple(vec![ty]);
                y = g.op(Op::builtin("tuple", ty.clone(), 0), &[y]);
            }
            let root = g.region(&[], &[y]);
            let expected = if accepted { Ok(()) } else { Err(Error::Limit) };
            assert_eq!(g.validate(root), expected, "{leaf:?} {levels}");
        }
    }
}

/// The results of an operation that runs a region are the parts of one more
/// tuple, so the deepest value it can give back has one level less.
#[test]
fn the_result_of_a_region_adds_a_level() {
    for name in ["call", "cond", "while", "scan"] {
        for (levels, expected) in [(62, Ok(())), (63, Err(Error::Limit))] {
            let mut g = AirBuilder::new();
            let (scalar, items) = match Type::f32([]) {
                Type::Tensor(p, _) => (Type::Scalar(p), Type::f32([Dim::Lit(0)])),
                _ => unreachable!(),
            };
            let mut ty = scalar.clone();
            let mut y = g.op(Op::builtin("input", ty.clone(), 0), &[]);
            for _ in 0..levels {
                ty = Type::Tuple(vec![ty]);
                y = g.op(Op::builtin("tuple", ty.clone(), 0), &[y]);
            }
            let flag = g.op(Op::builtin("const", Type::boolean(), 0), &[]);
            let no = g.region(std::slice::from_ref(&ty), &[flag]);
            let carry = g.op(Op::builtin("param", ty.clone(), 0), &[]);
            let body = g.region(std::slice::from_ref(&ty), &[carry]);
            let mut results = vec![ty.clone()];
            let (control, regions, args) = match name {
                "call" => (None, vec![body], vec![y]),
                "cond" => (Some(Control::Cond), vec![body, body], vec![flag, y]),
                "while" => {
                    let control = Control::While {
                        maximum: 0,
                        carry: 1,
                    };
                    (Some(control), vec![no, body], vec![y])
                }
                _ => {
                    results.push(items.clone());
                    let xs = g.op(Op::builtin("input", items.clone(), 1), &[]);
                    let item = Type::f32([]);
                    let x = g.op(Op::builtin("param", item.clone(), 1), &[]);
                    let step = g.region(&[ty.clone(), item], &[carry, x]);
                    let control = Control::Scan {
                        steps: Dim::Lit(0),
                        axis: 0,
                        reverse: false,
                        carry: 1,
                    };
                    (Some(control), vec![step], vec![y, xs])
                }
            };
            let mut op = Op::builtin(name, Type::Tuple(results), 0);
            op.control = control;
            let all = g.apply(op, &regions, &args);
            let z = g.op(Op::builtin("proj", ty.clone(), 0), &[all]);
            let root = g.region(&[], &[z]);
            assert_eq!(g.validate(root), expected, "{name} {levels}");
        }
    }
}

/// These regions run one another, the first one by the program itself. The
/// sealed form of a loop is the original one, without control attributes.
fn nested(name: &str, sealed: bool, levels: usize) -> (AirBuilder, usize) {
    let mut g = AirBuilder::new();
    let (ty, items) = (Type::f32([Dim::Lit(1)]), Type::f32([Dim::Lit(2)]));
    let mut body = None;
    for level in 0..=levels {
        let main = level == levels;
        let leaf = if main { "input" } else { "param" };
        let mut y = g.op(Op::builtin(leaf, ty.clone(), 0), &[]);
        if let Some(body) = body {
            let xs = g.op(Op::builtin("const", items.clone(), 0), &[]);
            let no = g.op(Op::builtin("const", Type::boolean(), 0), &[]);
            let mut results = vec![ty.clone()];
            let (control, regions, args) = match name {
                "call" => (None, vec![body], vec![y]),
                "cond" => (Some(Control::Cond), vec![body, body], vec![no, y]),
                "while" => {
                    let p = g.op(Op::builtin("param", ty.clone(), 0), &[]);
                    let less = g.op(Op::builtin("lt", ty.clone(), 0), &[p, p]);
                    let flag = if sealed { less } else { no };
                    let test = g.region(std::slice::from_ref(&ty), &[flag]);
                    let control = Control::While {
                        maximum: 0,
                        carry: 1,
                    };
                    (Some(control), vec![test, body], vec![y])
                }
                _ => {
                    results.push(items.clone());
                    let control = Control::Scan {
                        steps: Dim::Lit(2),
                        axis: 0,
                        reverse: false,
                        carry: 1,
                    };
                    (Some(control), vec![body], vec![y, xs])
                }
            };
            let result = match (name, sealed) {
                ("call", true) => ty.clone(),
                (_, true) => Type::f32([Dim::Lit(u32::MAX)]),
                _ => Type::Tuple(results),
            };
            let mut op = Op::builtin(name, result, 0);
            op.control = control.filter(|_| !sealed);
            y = g.apply(op, &regions, &args);
            if name != "call" || !sealed {
                y = g.op(Op::builtin("proj", ty.clone(), 0), &[y]);
            }
        }
        body = Some(match (name, main) {
            (_, true) => g.region(&[], &[y]),
            ("scan", _) if sealed => g.region(&[ty.clone(), ty.clone()], &[y]),
            ("scan", _) => {
                let x = g.op(Op::builtin("param", Type::f32([]), 1), &[]);
                g.region(&[ty.clone(), Type::f32([])], &[y, x])
            }
            _ => g.region(std::slice::from_ref(&ty), &[y]),
        });
    }
    (g, body.unwrap())
}
const NESTED: &str = "regions run one another more than 64 levels deep, \
                      put the inner ones into the regions that run them";

#[test]
fn regions_nest_at_most_64_levels() {
    let limits = inspection::Limits {
        bytes: 1 << 20,
        nodes: 65_536,
        items: 1 << 20,
        depth: 65_536,
    };
    let lock = inspection::lock();
    let open = |bytes: &[u8]| {
        let id = mf_types::ObjectType::AIR_SEGMENT.id_of(bytes);
        inspection::decode(bytes, id, &lock, limits).map(drop)
    };
    let text = |r: Result<(), Error>| r.map_err(|e| e.to_string());
    let deep = Err(NESTED.to_string());
    // A conditional has no sealed form. An older registry sealed the files.
    let older = [
        ("call", &include_bytes!("nested-call-65.air")[..]),
        ("while", include_bytes!("nested-while-65.air")),
        ("scan", include_bytes!("nested-scan-65.air")),
    ];
    for (name, sealed) in [
        ("call", false),
        ("cond", false),
        ("while", false),
        ("scan", false),
        ("call", true),
        ("while", true),
        ("scan", true),
    ] {
        let case = format!("{name}, sealed {sealed}");
        let (mut g, root) = nested(name, sealed, 64);
        assert_eq!(text(g.validate(root)), Ok(()), "{case}");
        assert!(Arena::default().intern(&g, root).is_ok(), "{case}");
        if sealed {
            let bytes = g.encode_segment(root).unwrap();
            assert_eq!(text(open(&bytes)), Ok(()), "{case}");
        }
        // The same for operations that only another root reads.
        let x = g.op(Op::builtin("input", Type::f32([]), 1), &[]);
        let other = g.region(&[], &[x]);
        assert_eq!(text(g.validate(other)), Ok(()), "{case}");

        let (mut g, root) = nested(name, sealed, 65);
        assert_eq!(text(g.validate(root)), deep, "{case}");
        assert_eq!(text(g.ordered(root).map(drop)), deep, "{case}");
        assert_eq!(text(g.encode_segment(root).map(drop)), deep, "{case}");
        let interned = Arena::default().intern(&g, root).map(drop);
        assert_eq!(text(interned), deep, "{case}");
        let x = g.op(Op::builtin("input", Type::f32([]), 1), &[]);
        let other = g.region(&[], &[x]);
        // That root is refused. It says nothing about this one.
        assert_eq!(text(g.validate(other)), Ok(()), "{case}");
    }
    for (name, bytes) in older {
        assert_eq!(text(open(bytes)), deep, "{name}");
    }
}

/// Only nesting counts. One region may run any number of others in a row.
#[test]
fn a_row_of_calls_is_not_nested() {
    let ty = Type::f32([]);
    let mut g = AirBuilder::new();
    let p = g.op(Op::builtin("param", ty.clone(), 0), &[]);
    let body = g.region(std::slice::from_ref(&ty), &[p]);
    let mut y = g.op(Op::builtin("input", ty.clone(), 0), &[]);
    for _ in 0..200 {
        y = g.apply(Op::builtin("call", ty.clone(), 0), &[body], &[y]);
    }
    let root = g.region(&[], &[y]);
    assert_eq!(g.validate(root), Ok(()));
}

/// A slot holds one given value, so all who read it need one type for it. A row
/// that nobody reads and a region that never runs count too.
#[test]
fn a_slot_is_read_with_one_type() {
    let refused = Err(Error::Invalid(
        "an input or weight slot holds one value, read it with one type or use another slot",
    ));
    let plain = |requested| Precision {
        requested,
        floor: None,
        unit: None,
    };
    let f = |dims: &[Dim]| Type::f32(dims.to_vec());
    let n = Dim::Lit;
    let var = |name: &str| Dim::Var(name.into());
    let t = || var("T");
    let plus = |a, b| Dim::Add(Box::new(a), Box::new(b));
    let twice = |a| Dim::Scale(2, Box::new(a));
    let factor = |name: &str| BoundedDim {
        name: name.into(),
        min: 1,
        max: 9,
    };
    let product = || Dim::Product(factor("A"), factor("B"));
    let short = |name: &str| BoundedDim {
        max: 3,
        ..factor(name)
    };
    let modulo = |a: Dim, k| a.modulo(k).unwrap();
    let half = |a: Dim| a.floor_div(2).unwrap();
    let of = |requested| Type::Tensor(plain(requested), vec![n(2)]);
    let floor = Type::Tensor(
        Precision {
            floor: Some(DType::F32),
            ..plain(DType::F16)
        },
        vec![n(2)],
    );
    let key = |name: &str| Type::Key(name.into(), 1);
    let pair = |ty: Type| Type::Tuple(vec![f(&[n(2)]), ty]);
    // The slots of a design, each with the types it is read with.
    let cases: Vec<(&str, bool, Vec<Vec<Type>>)> = vec![
        ("one type", true, vec![vec![f(&[n(2)]), f(&[n(2)])]]),
        ("two slots", true, vec![vec![f(&[n(2)])], vec![f(&[n(3)])]]),
        ("two sizes", false, vec![vec![f(&[n(2)]), f(&[n(3)])]]),
        ("two ranks", false, vec![vec![f(&[n(2)]), f(&[n(2), n(1)])]]),
        (
            "two element types",
            false,
            vec![vec![of(DType::F32), of(DType::I32)]],
        ),
        ("a floor", true, vec![vec![of(DType::F16), floor]]),
        (
            "both forms of rank zero",
            true,
            vec![vec![f(&[]), Type::Scalar(plain(DType::F32))]],
        ),
        (
            "a key and its words",
            false,
            vec![vec![key("threefry2x32"), of(DType::U32)]],
        ),
        (
            "two kinds of keys",
            false,
            vec![vec![key("rbg"), key("unsafe_rbg")]],
        ),
        (
            "a part of a tuple",
            false,
            vec![vec![pair(f(&[n(2)])), pair(f(&[n(3)]))]],
        ),
        ("a length", true, vec![vec![f(&[t()]), f(&[n(3)])]]),
        ("two lengths", true, vec![vec![f(&[t()]), f(&[var("U")])]]),
        (
            "a length and two sizes",
            false,
            vec![vec![f(&[t()]), f(&[n(2)]), f(&[n(3)])]],
        ),
        (
            "one length for two sizes of a type",
            false,
            vec![vec![f(&[t(), t()]), f(&[n(2), n(3)])]],
        ),
        (
            "one length for two slots",
            false,
            vec![vec![f(&[t()]), f(&[n(2)])], vec![f(&[t()]), f(&[n(3)])]],
        ),
        (
            "a length through another",
            false,
            vec![
                vec![f(&[t()]), f(&[var("U")])],
                vec![f(&[var("U")]), f(&[n(2)])],
                vec![f(&[t()]), f(&[n(3)])],
            ],
        ),
        (
            "a length and the next one",
            false,
            vec![vec![f(&[t()]), f(&[plus(t(), n(1))])]],
        ),
        (
            "an even size",
            true,
            vec![vec![f(&[twice(t())]), f(&[n(4)])]],
        ),
        (
            "an odd size",
            false,
            vec![vec![f(&[twice(t())]), f(&[n(3)])]],
        ),
        (
            "a length below zero",
            false,
            vec![vec![f(&[plus(t(), n(4))]), f(&[n(3)])]],
        ),
        (
            "a product that may fit",
            true,
            vec![vec![f(&[product()]), f(&[n(6)])]],
        ),
        (
            "two sizes beside a product",
            false,
            vec![vec![f(&[product()]), f(&[n(6)]), f(&[n(8)])]],
        ),
        (
            "a product of known factors",
            false,
            vec![
                vec![f(&[product()]), f(&[n(6)])],
                vec![f(&[var("A"), var("B")]), f(&[n(2), n(4)])],
            ],
        ),
        (
            "a sum and two sizes",
            false,
            vec![vec![f(&[plus(t(), var("U"))]), f(&[n(2)]), f(&[n(3)])]],
        ),
        (
            "a sum and one size twice",
            true,
            vec![vec![f(&[plus(t(), var("U"))]), f(&[n(2)]), f(&[n(2)])]],
        ),
        (
            "one sum for two slots",
            false,
            vec![
                vec![f(&[plus(t(), var("U"))]), f(&[n(2)])],
                vec![f(&[plus(var("U"), t())]), f(&[n(3)])],
            ],
        ),
        (
            "an even sum",
            false,
            vec![vec![f(&[plus(twice(t()), twice(var("U")))]), f(&[n(3)])]],
        ),
        (
            "a product and two lengths",
            false,
            vec![vec![f(&[product()]), f(&[t()]), f(&[plus(t(), n(1))])]],
        ),
        (
            "a length outside of its range",
            false,
            vec![
                vec![f(&[t()]), f(&[n(4)])],
                vec![f(&[Dim::Product(short("T"), factor("B"))])],
            ],
        ),
        (
            "a length at the end of its range",
            true,
            vec![
                vec![f(&[t()]), f(&[n(3)])],
                vec![f(&[Dim::Product(short("T"), factor("B"))])],
            ],
        ),
        (
            "a product above its range",
            false,
            vec![vec![f(&[product()]), f(&[n(82)])]],
        ),
        (
            "a remainder like its divisor",
            false,
            vec![vec![f(&[modulo(t(), 2)]), f(&[n(2)])]],
        ),
        (
            "a remainder below its divisor",
            true,
            vec![vec![f(&[modulo(t(), 2)]), f(&[n(1)])]],
        ),
        (
            "half of a short length",
            false,
            vec![
                vec![f(&[half(t())]), f(&[n(2)])],
                vec![f(&[Dim::Product(short("T"), factor("B"))])],
            ],
        ),
        (
            "a remainder of a known length",
            false,
            vec![vec![f(&[t(), modulo(t(), 4)]), f(&[n(6), n(3)])]],
        ),
    ];
    // Every order of the first `n` numbers.
    fn orders(n: usize) -> Vec<Vec<usize>> {
        if n == 0 {
            return vec![vec![]];
        }
        let shorter = orders(n - 1).into_iter();
        let insert = |order: Vec<usize>| {
            (0..n).map(move |at| {
                let mut order = order.clone();
                order.insert(at, n - 1);
                order
            })
        };
        shorter.flat_map(insert).collect()
    }
    let mut wrong = vec![];
    for (name, accepted, slots) in cases {
        let expected = if accepted { Ok(()) } else { refused.clone() };
        for op in ["input", "weight"] {
            let reads: Vec<_> = slots
                .iter()
                .enumerate()
                .flat_map(|(slot, types)| types.iter().map(move |ty| (slot as u32, ty)))
                .collect();
            if op == "weight" && reads.iter().any(|(_, t)| matches!(t, Type::Key(..))) {
                continue;
            }
            for order in orders(reads.len()) {
                for place in ["read", "unread", "branch"] {
                    if place == "branch" && op == "input" {
                        continue;
                    }
                    let mut g = AirBuilder::new();
                    let mut yields = vec![];
                    for (i, &at) in order.iter().enumerate() {
                        let (slot, ty) = reads[at];
                        let y = g.op(Op::builtin(op, ty.clone(), slot), &[]);
                        match place {
                            "unread" if i > 0 => (),
                            "branch" if i > 0 => {
                                let body = g.region(&[], &[y]);
                                let call = Op::builtin("call", ty.clone(), 0);
                                yields.push(g.apply(call, &[body], &[]))
                            }
                            _ => yields.push(y),
                        }
                    }
                    let root = g.region(&[], &yields);
                    let actual = g.validate(root);
                    // A second key, or a call that hides a type, has an earlier rule.
                    let earlier = matches!(
                        (name, op, place),
                        ("two kinds of keys", "input", "read")
                            | ("a part of a tuple", "weight", "branch")
                    );
                    if actual != expected && !(earlier && actual.is_err()) {
                        wrong.push(format!("{name}, {op}, {place}, {order:?}: {actual:?}"))
                    }
                }
            }
        }
    }
    // An input and a weight of one number are two slots, and another design in
    // the same builder has its own.
    let mut g = AirBuilder::new();
    let x = g.op(Op::builtin("input", f(&[n(2)]), 0), &[]);
    let w = g.op(Op::builtin("weight", f(&[n(3)]), 0), &[]);
    let root = g.region(&[], &[x, w]);
    let other = g.op(Op::builtin("input", f(&[n(3)]), 0), &[]);
    let second = g.region(&[], &[other]);
    assert_eq!((g.validate(root), g.validate(second)), (Ok(()), Ok(())));
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
    // An edit may not bring such a type in, read or unread.
    let mut arena = Arena::default();
    let id = arena.intern(&g, root).unwrap();
    let reshape = Op::new(lookup("reshape", 1).unwrap().clone(), f(&[n(2)]), [0, 0]);
    for (slot, accepted) in [(1, true), (0, false)] {
        let mut new = AirBuilder::new();
        let w = new.op(Op::builtin("weight", f(&[n(2), n(1)]), slot), &[]);
        let y = new.op(reshape.clone(), &[w]);
        assert_eq!(arena.replace(id, &[0], (&new, y)).is_ok(), accepted);
        let mut new = AirBuilder::new();
        let y = new.op(Op::builtin("weight", f(&[n(3)]), 0), &[]);
        new.op(Op::builtin("weight", f(&[n(4)]), slot), &[]);
        assert_eq!(arena.replace(id, &[1], (&new, y)).is_ok(), accepted);
    }
}

/// Each design in a builder has slots of its own. An unread row belongs to the
/// design whose rows it reads, or to the only one.
#[test]
fn the_slots_of_one_design_say_nothing_about_another() {
    for op in ["input", "weight"] {
        let read = |g: &mut AirBuilder, n| g.op(Op::builtin(op, Type::f32([Dim::Lit(n)]), 0), &[]);
        let alone = |n| {
            let mut g = AirBuilder::new();
            let x = read(&mut g, n);
            let root = g.region(&[], &[x]);
            g.ordered(root).unwrap()
        };
        let mut g = AirBuilder::new();
        let roots = [2, 3, 4].map(|n| {
            let x = read(&mut g, n);
            (n, x, g.region(&[], &[x]))
        });
        for (n, _, root) in roots {
            assert_eq!(g.ordered(root), Ok(alone(n)), "{op} {n}");
        }
        // Nothing says which design this one belongs to.
        let loose = read(&mut g, 5);
        for (n, _, root) in roots {
            assert_eq!(g.ordered(root), Ok(alone(n)), "{op} {n}");
        }
        // Now it reads the first design.
        let (_, first, _) = roots[0];
        let pair = Type::Tuple(vec![Type::f32([Dim::Lit(2)]), Type::f32([Dim::Lit(5)])]);
        g.op(Op::builtin("tuple", pair, 0), &[first, loose]);
        for (n, _, root) in roots {
            assert_eq!(g.ordered(root).is_ok(), n != 2, "{op} {n}");
        }
        // A design that does not fit itself is refused, and only this one.
        let (x, y) = (read(&mut g, 6), read(&mut g, 7));
        let bad = g.region(&[], &[x, y]);
        assert!(g.ordered(bad).is_err());
        assert_eq!(g.ordered(roots[1].2), Ok(alone(3)));
    }
}

/// The comparison of sizes with symbols has a limit of work. Behind it there is
/// no answer, which is a refusal. Two plain lengths need no such work.
#[test]
fn a_slot_without_an_answer_is_refused() {
    // Half of the half and so on, which has no short form.
    let deep = |i: u32| {
        let start = Dim::Add(Box::new(Dim::Var("T".into())), Box::new(Dim::Lit(i)));
        (0..60).fold(start, |d, _| d.floor_div(2).unwrap())
    };
    let build = |lengths: [u32; 2], last: bool| {
        let mut g = AirBuilder::new();
        let mut yields = vec![];
        let mut read =
            |slot, d: Vec<Dim>| yields.push(g.op(Op::builtin("weight", Type::f32(d), slot), &[]));
        let plain = |read: &mut dyn FnMut(u32, Vec<Dim>)| {
            lengths.map(|n| read(u32::from(last) * 2, vec![Dim::Lit(n)]))
        };
        if !last {
            plain(&mut read);
        }
        read(1, (0..1500).map(deep).collect());
        read(1, (1500..3000).map(deep).collect());
        if last {
            plain(&mut read);
        }
        let root = g.region(&[], &yields);
        (g, root)
    };
    for last in [false, true] {
        let (g, root) = build([2, 3], last);
        assert_eq!(
            g.validate(root),
            Err(Error::Invalid(
                "an input or weight slot holds one value, read it with one type or use another slot"
            ))
        );
    }
    let (g, root) = build([2, 2], false);
    assert_eq!(g.validate(root), Err(Error::Limit));
}

/// The ranges that the reads of a slot declare for a symbol have a common value,
/// also if one of them is unread. Another design has its own symbols.
#[test]
fn the_reads_of_a_slot_have_common_ranges() {
    let pinned = |min, max| {
        let factor = |name: &str, min, max| BoundedDim {
            name: name.into(),
            min,
            max,
        };
        Type::f32([Dim::Product(factor("T", min, max), factor("B", 1, 1))])
    };
    for op in ["input", "weight"] {
        for ((a, b), (c, d), fits) in [
            ((2, 2), (3, 3), false),
            ((3, 3), (2, 2), false),
            ((1, 3), (4, 9), false),
            ((1, 4), (4, 9), true),
        ] {
            for unread in [false, true] {
                let mut g = AirBuilder::new();
                let x = g.op(Op::builtin(op, pinned(a, b), 0), &[]);
                let y = g.op(Op::builtin(op, pinned(c, d), 0), &[]);
                let used = if unread { vec![x] } else { vec![x, y] };
                let root = g.region(&[], &used);
                let expected = if fits {
                    Ok(())
                } else {
                    Err(Error::Invalid("dimension ranges have no common value"))
                };
                assert_eq!(g.validate(root), expected, "{op} {a} {b} {c} {d} {unread}");
            }
            let mut g = AirBuilder::new();
            let x = g.op(Op::builtin(op, pinned(a, b), 0), &[]);
            let first = g.region(&[], &[x]);
            let y = g.op(Op::builtin(op, pinned(c, d), 0), &[]);
            let second = g.region(&[], &[y]);
            assert_eq!((g.validate(first), g.validate(second)), (Ok(()), Ok(())));
        }
    }
}

/// A design with another mistake keeps the message of this mistake.
#[test]
fn the_slot_rule_speaks_last() {
    let f = |n| Type::f32([Dim::Lit(n)]);
    let build = |setting, slot| {
        let mut g = AirBuilder::new();
        let x = g.op(Op::builtin("weight", f(2), 0), &[]);
        let y = g.op(Op::builtin("add", f(2), setting), &[x, x]);
        let z = g.op(Op::builtin("weight", f(3), slot), &[]);
        (g, y, z)
    };
    let mut arena = Arena::default();
    let (mut g, y, z) = build(0, 1);
    let root = g.region(&[], &[y, z]);
    let id = arena.intern(&g, root).unwrap();
    let (other, slot) = (build(9, 1), build(9, 0));
    let expected = arena.replace(id, &[0], (&other.0, other.1)).unwrap_err();
    let actual = arena.replace(id, &[0], (&slot.0, slot.1)).unwrap_err();
    assert_eq!(actual, expected);
    let (alone, y, _) = build(0, 0);
    assert!(arena.replace(id, &[0], (&alone, y)).is_err());
    for unread in [false, true] {
        let root = |(mut g, y, z): (AirBuilder, usize, usize)| {
            let used = if unread { vec![y] } else { vec![y, z] };
            let root = g.region(&[], &used);
            (g, root)
        };
        let (g, at) = root(build(9, 1));
        let expected = g.validate(at).unwrap_err();
        let (g, at) = root(build(9, 0));
        assert_eq!(g.validate(at), Err(expected.clone()), "{unread}");
        assert_eq!(g.ordered(at), Err(expected.clone()), "{unread}");
        assert_eq!(arena.intern(&g, at), Err(expected), "{unread}");
        let (g, at) = root(build(0, 0));
        assert!(matches!(g.validate(at), Err(Error::Invalid(why)) if why.contains("slot")));
    }
}

/// A sealed design has only the rows in use. What an unread row says about a
/// symbol does not help it, and a design that is accepted opens again.
#[test]
fn an_unread_row_does_not_help_the_design_in_use() {
    let t = || Dim::Var("T".into());
    // One is the only value of T.
    let pinned = || {
        let one = |name: &str| BoundedDim {
            name: name.into(),
            min: 1,
            max: 1,
        };
        let ty = Type::f32([Dim::Product(one("T"), one("B"))]);
        Op::builtin("weight", ty, 9)
    };
    // These need too much work, or numbers that are too large, unless T is one.
    let deep = |i| {
        let start = Dim::Add(Box::new(t()), Box::new(Dim::Lit(i)));
        (0..60).fold(start, |d, _| d.floor_div(2).unwrap())
    };
    let large = 1 << 62;
    let scaled = Dim::Scale(large, Box::new(Dim::Scale(large, Box::new(t()))));
    let back = scaled.floor_div(large).unwrap().floor_div(large).unwrap();
    let work: [Vec<Dim>; 2] = [
        (0..1500).map(deep).collect(),
        (1500..3000).map(deep).collect(),
    ];
    for sizes in [work, [vec![t()], vec![back]]] {
        for (used, unread) in [(true, false), (false, true), (false, false)] {
            let mut g = AirBuilder::new();
            let mut ids: Vec<_> = sizes
                .iter()
                .map(|d| g.op(Op::builtin("weight", Type::f32(d.clone()), 0), &[]))
                .collect();
            if used {
                ids.push(g.op(pinned(), &[]))
            }
            if unread {
                g.op(pinned(), &[]);
            }
            let root = g.region(&[], &ids);
            let expected = if used { Ok(()) } else { Err(Error::Limit) };
            assert_eq!(g.validate(root), expected, "{used} {unread}");
            let mut arena = Arena::default();
            match arena.intern(&g, root) {
                Ok(id) => {
                    let reader = arena.read(id).unwrap();
                    assert_eq!(mf_air::inspection::validate(&reader), Ok(()));
                    assert_eq!(arena.se_root(id), g.ordered(root));
                }
                Err(e) => assert_eq!(Err(e), expected),
            }
        }
    }
    // Equal pairs of sizes are one question, so a long type is no work.
    let rank = 900_000;
    let mut g = AirBuilder::new();
    let x = g.op(Op::builtin("weight", Type::f32(vec![t(); rank]), 0), &[]);
    let y = g.op(
        Op::builtin("weight", Type::f32(vec![Dim::Lit(1); rank]), 0),
        &[],
    );
    g.op(pinned(), &[]);
    let root = g.region(&[], &[x, y]);
    let bytes = g.encode_segment(root).unwrap();
    let lock: Vec<_> = g.dependencies(root).unwrap().into_values().collect();
    let limits = Limits {
        bytes: bytes.len(),
        nodes: 10,
        items: 10 * rank,
        depth: 10,
    };
    let id = mf_types::ObjectType::AIR_SEGMENT.id_of(&bytes);
    let opened = mf_air::inspection::decode(&bytes, id, &lock, limits).unwrap();
    assert_eq!(mf_air::inspection::validate(&opened), Ok(()));
    assert_eq!(mf_air::inspection::digest(&opened), g.ordered(root));
}

type Part<'a> = &'a dyn Fn(&mut AirBuilder) -> usize;

fn weight(g: &mut AirBuilder, ty: Type, slot: u32) -> usize {
    g.op(Op::builtin("weight", ty, slot), &[])
}

/// An edit has to give the answer of the finished design. `kept` stays, `new`
/// takes the place of `old`, and the `unread` rows come with it.
fn edit(kept: Part, old: Part, new: Part, unread: Part, expected: Result<(), Error>) {
    let mut g = AirBuilder::new();
    let ids = [kept(&mut g), old(&mut g)];
    let root = g.region(&[], &ids);
    let mut arena = Arena::default();
    let id = arena.intern(&g, root).unwrap();
    let mut finished = AirBuilder::new();
    let ids = [kept(&mut finished), new(&mut finished)];
    unread(&mut finished);
    let root = finished.region(&[], &ids);
    assert_eq!(finished.validate(root), expected);
    for unread_first in [false, true] {
        let mut g = AirBuilder::new();
        if unread_first {
            unread(&mut g);
        }
        let at = new(&mut g);
        if !unread_first {
            unread(&mut g);
        }
        let edited = arena.replace(id, &[1], (&g, at));
        assert_eq!(edited.clone().map(drop), expected, "{unread_first}");
        if let Ok(next) = edited {
            assert_eq!(arena.se_root(next), finished.ordered(root));
        }
    }
}

#[test]
fn an_unread_row_of_an_edit_meets_the_rows_that_stay() {
    let f = |n| Type::f32([Dim::Lit(n)]);
    let refused = Err(Error::Invalid(
        "an input or weight slot holds one value, read it with one type or use another slot",
    ));
    for (size, expected) in [(2, Ok(())), (3, refused)] {
        edit(
            &|g| weight(g, f(2), 1),
            &|g| weight(g, f(4), 0),
            &|g| weight(g, f(4), 2),
            &|g| weight(g, f(size), 1),
            expected,
        );
    }
}

/// The numbers of the new part are too large unless T is one. The row that
/// stays may say so, an unread row may not.
#[test]
fn an_edit_knows_the_lengths_of_the_rows_that_stay() {
    let t = || Dim::Var("T".into());
    let one = |name: &str| BoundedDim {
        name: name.into(),
        min: 1,
        max: 1,
    };
    let pinned = || Type::f32([Dim::Product(one("T"), one("B"))]);
    let large = 1 << 62;
    let scaled = Dim::Scale(large, Box::new(Dim::Scale(large, Box::new(t()))));
    let back = scaled.floor_div(large).unwrap().floor_div(large).unwrap();
    let both = |g: &mut AirBuilder, slots: [u32; 2]| {
        let types = [Type::f32([t()]), Type::f32([back.clone()])];
        let ids = [0, 1].map(|i| weight(g, types[i].clone(), slots[i]));
        g.op(Op::builtin("tuple", Type::Tuple(types.into()), 0), &ids)
    };
    let unrelated = || Type::f32([Dim::Lit(2)]);
    for (kept, unread, expected) in [
        (pinned(), unrelated(), Ok(())),
        (pinned(), pinned(), Ok(())),
        (unrelated(), pinned(), Err(Error::Limit)),
    ] {
        edit(
            &|g| weight(g, kept.clone(), 9),
            &|g| both(g, [1, 2]),
            &|g| both(g, [0, 0]),
            &|g| weight(g, unread.clone(), 8),
            expected,
        );
    }
}

/// A link without a row in the replacement does not find a row that stays.
#[test]
fn an_edit_does_not_fill_a_missing_row() {
    let ty = || Type::f32([Dim::Lit(2)]);
    let mut g = AirBuilder::new();
    let ids = [0, 1, 2].map(|slot| weight(&mut g, ty(), slot));
    let root = g.region(&[], &ids);
    let mut arena = Arena::default();
    let id = arena.intern(&g, root).unwrap();
    let missing = Err(Error::Invalid("replace a dangling link"));
    for far in [0, 1, 2, 3, usize::MAX - 2] {
        let mut new = AirBuilder::new();
        let x = new.op(Op::builtin("square", ty(), 0), &[2 + far]);
        let y = weight(&mut new, ty(), 3);
        for at in [x, 2 + far] {
            assert_eq!(arena.replace(id, &[0], (&new, at)), missing, "{at}");
        }
        assert_eq!(arena.replace(id, &[0], (&new, y)), missing);
    }
}

/// The rule on the slots comes after all others, also after the boundary of an
/// edit. Any other mistake keeps its message.
#[test]
fn an_edit_names_the_other_mistake_first() {
    let f = |n| Type::f32([Dim::Lit(n)]);
    let mut g = AirBuilder::new();
    let ids = [weight(&mut g, f(2), 1), weight(&mut g, f(4), 0)];
    let root = g.region(&[], &ids);
    let mut arena = Arena::default();
    let id = arena.intern(&g, root).unwrap();
    // The new part does not fit its port. It, or an unread row, reads slot 1.
    let boundary = Err(Error::Invalid("match the replacement port type and role"));
    for (slot, unread) in [(2, 3), (1, 3), (2, 1), (1, 1)] {
        let mut new = AirBuilder::new();
        let at = weight(&mut new, f(3), slot);
        weight(&mut new, f(3), unread);
        let edited = arena.replace(id, &[1], (&new, at));
        assert_eq!(edited, boundary, "{slot} {unread}");
    }
}

/// The replacement alone does not know that T is two, but the finished design does.
/// An edit that is refused for its boundary only says so.
#[test]
fn an_edit_names_only_a_mistake_of_the_finished_design() {
    let open = || Type::f32([Dim::Var("T".into())]);
    let two = || Type::f32([Dim::Lit(2)]);
    let boundary = Error::Invalid("match the replacement port type and role");
    let types = Error::Invalid("match operand types, arity and result ports");
    for (tied, mistake) in [(two(), boundary), (open(), types)] {
        let mut g = AirBuilder::new();
        let kept = [(open(), 0), (tied, 0), (two(), 1)];
        let kept = kept.map(|(ty, slot)| weight(&mut g, ty, slot));
        let root = g.region(&[], &kept);
        let mut arena = Arena::default();
        let id = arena.intern(&g, root).unwrap();
        let mut new = AirBuilder::new();
        let port = weight(&mut new, Type::f32([Dim::Lit(3)]), 2);
        let x = weight(&mut new, open(), 3);
        let y = weight(&mut new, two(), 4);
        let sum = new.op(Op::builtin("add", two(), 0), &[x, y]);
        let pair = Type::Tuple(vec![Type::f32([Dim::Lit(3)]), two()]);
        new.op(Op::builtin("tuple", pair, 0), &[port, sum]);
        let edited = arena.replace(id, &[2], (&new, port)).unwrap_err();
        assert_eq!(edited, mistake);
    }
}

/// The replacement answers for its own unread rows before the design does.
#[test]
fn an_edit_checks_the_unread_rows_before_the_depth() {
    let (g, root) = nested("call", true, 40);
    let mut arena = Arena::default();
    let id = arena.intern(&g, root).unwrap();
    let (mut new, inner) = nested("call", true, 40);
    let at = new.rows()[inner].links[0];
    let path = [0; 2 * 40 + 1];
    let deep = arena.replace(id, &path, (&new, at)).unwrap_err();
    assert_eq!(deep.to_string(), NESTED);
    let x = new.op(Op::builtin("weight", Type::f32([]), 0), &[]);
    new.op(Op::builtin("add", Type::f32([]), 9), &[x, x]);
    let setting = arena.replace(id, &path, (&new, at)).unwrap_err();
    assert_eq!(setting, Error::Invalid("SettingInvalid"));
}

/// A row is unused only if no root of the builder reads it. Each design gets the
/// answer and the root that it has alone.
#[test]
fn a_design_beside_another_has_its_own_answer() {
    let f = |dims: &[Dim]| Type::f32(dims.to_vec());
    let t = || Dim::Var("T".into());
    let state = || Type::State(Box::new(Type::f32([])));
    let pinned = |min| {
        let one = |name: &str, min| BoundedDim {
            name: name.into(),
            min,
            max: min,
        };
        Type::f32([Dim::Product(one("T", min), one("B", 1))])
    };
    let plain = |g: &mut AirBuilder| {
        let x = weight(g, f(&[Dim::Lit(2)]), 0);
        g.region(&[], &[x])
    };
    let integers = |g: &mut AirBuilder| {
        let x = g.op(Op::builtin("input", int(), 0), &[]);
        let y = g.op(Op::builtin("add", int(), 0), &[x, x]);
        g.region(&[], &[y])
    };
    let reshape = |g: &mut AirBuilder| {
        let x = weight(g, f(&[t()]), 1);
        let reshape = registry::lookup("reshape", 1).unwrap().clone();
        let y = g.op(Op::new(reshape, f(&[Dim::Lit(1), t()]), [0, 0]), &[x]);
        g.region(&[], &[y])
    };
    let stored = |g: &mut AirBuilder| {
        let mut read = Op::builtin("state_in", state(), 0);
        read.role = Role::State("s".into());
        let old = g.op(read, &[]);
        let x = g.op(Op::builtin("input", f(&[]), 0), &[]);
        let mut write = Op::builtin("state_out", state(), 0);
        write.role = Role::State("s".into());
        write.control = Some(Control::State { delay: 1 });
        let new = g.op(write, &[old, x]);
        g.region(&[], &[new])
    };
    // Each of these says something else about T, also in an unread row.
    let two = |g: &mut AirBuilder| {
        let x = weight(g, pinned(2), 2);
        weight(g, pinned(2), 3);
        g.region(&[], &[x])
    };
    let three = |g: &mut AirBuilder| {
        let x = weight(g, pinned(3), 2);
        weight(g, pinned(3), 3);
        g.region(&[], &[x])
    };
    type Design<'a> = &'a dyn Fn(&mut AirBuilder) -> usize;
    let designs: [(&str, Design); 6] = [
        ("plain", &plain),
        ("integers", &integers),
        ("reshape", &reshape),
        ("state", &stored),
        ("T is two", &two),
        ("T is three", &three),
    ];
    let mut wrong = vec![];
    for (a, first) in designs {
        for (b, second) in designs {
            let mut g = AirBuilder::new();
            let roots = [first(&mut g), second(&mut g)];
            for (root, (name, design)) in roots.into_iter().zip([(a, first), (b, second)]) {
                let mut one = AirBuilder::new();
                let alone = design(&mut one);
                assert_eq!(one.validate(alone), Ok(()), "{name}");
                if g.validate(root) != Ok(()) || g.ordered(root) != one.ordered(alone) {
                    wrong.push(format!("{name} in {a} beside {b}: {:?}", g.validate(root)))
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // What no root reads stays unused, also when it reads a design or a part of it.
    let refused = Err(Error::Invalid(
        "return the terminal dependency of each mandatory effect",
    ));
    for shared in [false, true] {
        let mut g = AirBuilder::new();
        let x = g.op(Op::builtin("input", int(), 0), &[]);
        let y = g.op(Op::builtin("add", int(), 0), &[x, x]);
        let roots = [g.region(&[], &[x]), g.region(&[], &[x, y])];
        assert_eq!(roots.map(|root| g.validate(root)), [Ok(()), Ok(())]);
        let x = if shared { y } else { weight(&mut g, int(), 7) };
        g.op(Op::builtin("add", int(), 0), &[x, x]);
        let answers = roots.map(|root| g.validate(root));
        assert_eq!(answers, [refused.clone(), refused.clone()], "{shared}");
    }
}
fn int() -> Type {
    let requested = DType::I32;
    let (floor, unit) = (None, None);
    let precision = Precision {
        requested,
        floor,
        unit,
    };
    Type::Tensor(precision, vec![Dim::Lit(2)])
}

/// The sizes of the slots are decided, also with quotients, remainders and
/// products. A design is accepted only if some lengths give every slot one size.
#[test]
fn some_lengths_fit_or_the_design_is_refused() {
    let v = |name: &str| Dim::Var(name.into());
    let plus = |a, b| Dim::Add(Box::new(a), Box::new(b));
    let times = |n, d| Dim::Scale(n, Box::new(d));
    let n = Dim::Lit;
    let over = |d: Dim, k| d.floor_div(k).unwrap();
    let rest = |d: Dim, k| d.modulo(k).unwrap();
    let up_to = |name: &str, max| BoundedDim {
        name: name.into(),
        min: 2,
        max,
    };
    let product = |a, b, max| Dim::Product(up_to(a, max), up_to(b, max));
    let coins = || {
        let two = plus(times(6, v("A")), times(10, v("B")));
        plus(two, times(15, v("C")))
    };
    let t = || v("T");
    // The slots of a design, each with all sizes it is read with.
    let cases: Vec<(&str, bool, Vec<Vec<Dim>>)> = vec![
        (
            "a quotient that skips it",
            false,
            vec![vec![n(7), over(times(4, t()), 3)]],
        ),
        ("a quotient", true, vec![vec![n(8), over(times(4, t()), 3)]]),
        (
            "a remainder",
            true,
            vec![vec![n(5), rest(times(3, t()), 7)]],
        ),
        (
            "an odd remainder",
            false,
            vec![vec![n(5), rest(times(4, t()), 6)]],
        ),
        (
            "two remainders of one length",
            true,
            vec![vec![n(2), rest(t(), 3)], vec![n(3), rest(t(), 5)]],
        ),
        (
            "two that no length has",
            false,
            vec![vec![n(1), rest(t(), 4)], vec![n(2), rest(t(), 6)]],
        ),
        (
            "a quotient and its remainder",
            false,
            vec![
                vec![n(9), over(t(), 5)],
                vec![n(4), rest(t(), 5)],
                vec![n(48), t()],
            ],
        ),
        ("a sum that skips it", false, vec![vec![n(29), coins()]]),
        ("a sum", true, vec![vec![n(31), coins()]]),
        ("a product", true, vec![vec![n(35), product("A", "B", 9)]]),
        (
            "a product with a large factor",
            false,
            vec![vec![n(26), product("A", "B", 9)]],
        ),
        ("a square", true, vec![vec![n(49), product("A", "A", 9)]]),
        ("no square", false, vec![vec![n(50), product("A", "A", 9)]]),
        (
            "a product and a sum",
            false,
            vec![
                vec![n(35), product("A", "B", 9)],
                vec![n(13), plus(v("A"), v("B"))],
            ],
        ),
        (
            "one size below zero",
            false,
            vec![vec![plus(times(-1, product("A", "B", 9)), n(3))]],
        ),
        (
            "one size of a small length",
            true,
            vec![vec![plus(times(-1, product("A", "B", 9)), n(4))]],
        ),
        (
            "a square and a remainder it never has",
            false,
            vec![vec![
                n(2),
                rest(product("B", "B", 14), 5),
                plus(v("A"), over(plus(v("B"), v("C")), 4)),
            ]],
        ),
        (
            "a square and a remainder it has",
            true,
            vec![vec![
                n(4),
                rest(product("B", "B", 14), 5),
                plus(v("A"), over(plus(v("B"), v("C")), 4)),
            ]],
        ),
        (
            "very large lengths",
            true,
            vec![vec![times(65_537, t()), times(65_536, v("U"))]],
        ),
    ];
    for (name, good, slots) in cases {
        for unread in [false, true] {
            let mut g = AirBuilder::new();
            let mut used = vec![];
            for (slot, sizes) in (0..).zip(&slots) {
                for (at, d) in sizes.iter().enumerate() {
                    let x = weight(&mut g, Type::f32([d.clone()]), slot);
                    if at == 0 || !unread {
                        used.push(x)
                    }
                }
            }
            let root = g.region(&[], &used);
            assert_eq!(g.validate(root).is_ok(), good, "{name}, unread {unread}");
            let mut arena = Arena::default();
            assert_eq!(arena.intern(&g, root).is_ok(), good, "{name}");
        }
    }
    // Large factors take more work than the limit. That is no answer.
    let mut g = AirBuilder::new();
    let ids =
        [n(4_292_870_399), product("A", "B", u32::MAX)].map(|d| weight(&mut g, Type::f32([d]), 0));
    let root = g.region(&[], &ids);
    assert_eq!(g.validate(root), Err(Error::Limit));
}

/// The mistakes of one design are no mistakes of another one in the builder.
#[test]
fn a_valid_design_beside_an_invalid_one_keeps_its_root() {
    let f = || Type::f32([Dim::Lit(2)]);
    let input = |g: &mut AirBuilder| g.op(Op::builtin("input", f(), 0), &[]);
    let valid = |g: &mut AirBuilder| {
        let x = input(g);
        let y = g.op(Op::builtin("square", f(), 0), &[x]);
        weight(g, f(), 1);
        (y, g.region(&[], &[y]))
    };
    let badly_typed = |g: &mut AirBuilder| {
        let x = weight(g, Type::f32([Dim::Lit(3)]), 0);
        g.op(Op::builtin("square", f(), 0), &[x])
    };
    let live = |g: &mut AirBuilder| {
        let mut op = Op::builtin("batch", f(), 0);
        op.interaction = Interaction::Live;
        g.op(op, &[])
    };
    let tall = |g: &mut AirBuilder| {
        let x = input(g);
        let ty = (0..64).fold(f(), |t, _| Type::Tuple(vec![t]));
        g.op(Op::builtin("tuple", ty, 0), &[x])
    };
    let tall_twice = |g: &mut AirBuilder| {
        // One such row reads the other, and an operation that can fail.
        let x = g.op(Op::builtin("input", int(), 3), &[]);
        let y = g.op(Op::builtin("add", int(), 0), &[x, x]);
        let ty = (0..70).fold(f(), |t, _| Type::Tuple(vec![t]));
        let z = g.op(Op::builtin("tuple", ty.clone(), 0), &[y]);
        g.op(Op::builtin("tuple", ty, 0), &[z])
    };
    let unfinished = |g: &mut AirBuilder| {
        let mut op = Op::builtin("state_in", Type::State(Box::new(f())), 0);
        op.role = Role::State("s".into());
        g.op(op, &[])
    };
    let nested = |g: &mut AirBuilder| {
        let mut x = input(g);
        for _ in 0..65 {
            let body = g.region(&[], &[x]);
            x = g.apply(Op::builtin("call", f(), 0), &[body], &[])
        }
        x
    };
    let dangling = |g: &mut AirBuilder| g.op(Op::builtin("square", f(), 0), &[usize::MAX / 2]);
    let one_slot = |g: &mut AirBuilder| {
        let ty = |n| Type::f32([Dim::Lit(n)]);
        let rows = [2, 3].map(|n| weight(g, ty(n), 0));
        let pair = Type::Tuple(vec![ty(2), ty(3)]);
        g.op(Op::builtin("tuple", pair, 0), &rows)
    };
    type Part<'a> = &'a dyn Fn(&mut AirBuilder) -> usize;
    let partners: [(&str, Part); 8] = [
        ("a type mistake", &badly_typed),
        ("an interaction", &live),
        ("a tall type", &tall),
        ("two tall types", &tall_twice),
        ("a state that is never written", &unfinished),
        ("65 levels", &nested),
        ("a dangling link", &dangling),
        ("one slot of two types", &one_slot),
    ];
    let mut one = AirBuilder::new();
    let (_, alone) = valid(&mut one);
    let expected = one.ordered(alone);
    assert!(expected.is_ok());
    let mut wrong = vec![];
    for (name, partner) in partners {
        for first in [false, true] {
            for unread in [false, true] {
                let mut g = AirBuilder::new();
                let before = first.then(|| valid(&mut g));
                let x = partner(&mut g);
                let bad = g.region(&[], &[x]);
                if unread {
                    // It belongs to the design that it reads.
                    g.op(Op::builtin("square", f(), 9), &[x]);
                }
                let (y, root) = before.unwrap_or_else(|| valid(&mut g));
                if g.validate(root) != Ok(()) || g.ordered(root) != expected {
                    wrong.push(format!("beside {name}: {:?}", g.validate(root)));
                    continue;
                }
                let mut arena = Arena::default();
                let id = arena.intern(&g, root).unwrap();
                assert_eq!(arena.se_root(id), expected);
                // The other one is still refused, for the mistake it has alone.
                let mut other = AirBuilder::new();
                let own = partner(&mut other);
                let alone = other.region(&[], &[own]);
                if unread {
                    other.op(Op::builtin("square", f(), 9), &[own]);
                }
                let refused = other.validate(alone);
                assert!(refused.is_err(), "{name}");
                assert_eq!(g.validate(bad), refused, "{name}");
                assert_eq!(arena.intern(&g, bad).map(drop), refused, "{name}");
                // A design that reads a part of it is refused as well.
                let both = g.region(&[], &[x, y]);
                assert!(g.validate(both).is_err(), "{name}");
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // Nothing says whose mistake this is, so no design may leave it out.
    let mut g = AirBuilder::new();
    let (_, root) = valid(&mut g);
    let (_, other) = valid(&mut g);
    badly_typed(&mut g);
    for root in [root, other] {
        assert!(g.validate(root).is_err());
    }
}

/// A refused design names the same mistake alone and beside another one.
#[test]
fn a_refusal_names_the_mistake_that_the_design_has_alone() {
    let n = |n| Type::f32([Dim::Lit(n)]);
    let add = |ty, words| Op::builtin("add", ty, words);
    // An unread row reads a mistake of the other design, a later one has its own.
    for beside in [false, true] {
        let mut g = AirBuilder::new();
        let x = weight(&mut g, n(2), 0);
        let root = g.region(&[], &[x]);
        let y = g.op(add(n(2), 9), &[x, x]);
        let z = weight(&mut g, n(3), 1);
        g.op(add(n(2), 0), &[x, z]);
        g.op(add(n(2), 0), &[y, x]);
        if beside {
            g.region(&[], &[y]);
        }
        let expected = Err(Error::Invalid("SettingInvalid"));
        assert_eq!(g.validate(root), expected, "{beside}");
    }
    // These two rows may belong to different designs, but this one is refused
    // either way.
    let pinned = |min| {
        let one = |name: &str, min| BoundedDim {
            name: name.into(),
            min,
            max: min,
        };
        Type::f32([Dim::Product(one("T", min), one("B", 1))])
    };
    for beside in [false, true] {
        let mut g = AirBuilder::new();
        weight(&mut g, pinned(2), 1);
        weight(&mut g, pinned(3), 2);
        let x = weight(&mut g, n(2), 0);
        let y = g.op(add(n(2), 9), &[x, x]);
        let root = g.region(&[], &[y]);
        if beside {
            let z = weight(&mut g, n(2), 3);
            g.region(&[], &[z]);
        }
        let expected = Err(Error::Invalid("dimension ranges have no common value"));
        assert_eq!(g.validate(root), expected, "{beside}");
    }
}

/// A learning record has one answer for all its designs, the first refusal.
#[test]
fn a_record_with_an_invalid_design_is_refused() {
    use mf_air::learning::{Body, Learning};
    let f = || Type::f32([]);
    // The model, then its objective, in one builder.
    let check = |model: bool, objective: bool| {
        let mut g = AirBuilder::new();
        let words = |good| if good { 0 } else { 9 };
        let x = g.op(Op::builtin("input", f(), 0), &[]);
        let x = g.op(Op::builtin("neg", f(), words(model)), &[x]);
        let root = g.region(&[], &[x]);
        let y = g.op(Op::builtin("param", f(), 0), &[]);
        let wrong = if objective {
            f()
        } else {
            Type::f32([Dim::Lit(3)])
        };
        let y = g.op(Op::builtin("square", wrong, 0), &[y]);
        let loss = g.region(&[f()], &[y]);
        let answers = [root, loss].map(|root| g.validate(root));
        let record = Learning {
            model: Body { graph: &g, root },
            objective: Some(Body {
                graph: &g,
                root: loss,
            }),
            signals: vec![],
            parts: vec![],
            contexts: vec![],
            updates: vec![],
        };
        (answers, record.check().map(drop))
    };
    let ([model, loss], both) = check(true, true);
    assert_eq!([model, loss, both], [Ok(()), Ok(()), Ok(())]);
    let ([model, loss], both) = check(true, false);
    assert_eq!(model, Ok(()));
    assert!(loss.is_err());
    assert_eq!(both, loss);
    let ([model, loss], both) = check(false, true);
    assert_eq!(loss, Ok(()));
    assert!(model.is_err());
    assert_eq!(both, model);
    let ([model, loss], both) = check(false, false);
    assert!(model.is_err() && loss.is_err() && model != loss);
    assert_eq!(both, model);
}

/// The range of a length in one design says nothing about another one, and nothing
/// about an unread part that reads no design.
#[test]
fn a_design_does_not_borrow_a_range_from_another() {
    let open = |name: &str| Type::f32([Dim::Var(name.into())]);
    let fixed = |name: &str| {
        let (min, max) = (2, 2);
        let two = || BoundedDim {
            name: name.into(),
            min,
            max,
        };
        Type::f32([Dim::Product(two(), two())])
    };
    // The lengths that the design, another design and an unread row fix.
    for (own, beside, unread) in [
        ("", "", ""),
        ("", "T", ""),
        ("T", "U", ""),
        ("TU", "", ""),
        ("TU", "TU", ""),
        ("", "TU", ""),
        ("", "", "TU"),
        ("", "T", "U"),
    ] {
        for reads in [false, true] {
            let mut g = AirBuilder::new();
            let pins = |g: &mut AirBuilder, names: &str, slot| {
                let pin = |(i, name): (usize, char)| {
                    let slot = slot + u32::try_from(i).unwrap();
                    weight(g, fixed(&name.to_string()), slot)
                };
                names.chars().enumerate().map(pin).collect::<Vec<_>>()
            };
            let x = weight(&mut g, open("T"), 0);
            let y = weight(&mut g, open("U"), 1);
            let mut yields = pins(&mut g, own, 10);
            yields.extend([x, y]);
            let root = g.region(&[], &yields);
            if !beside.is_empty() {
                let yields = pins(&mut g, beside, 20);
                g.region(&[], &yields);
            }
            pins(&mut g, unread, 30);
            // Without the ranges these two lengths are not the same.
            let (a, b) = if reads {
                (x, y)
            } else {
                let a = weight(&mut g, open("T"), 3);
                (a, weight(&mut g, open("U"), 4))
            };
            g.op(Op::builtin("add", open("T"), 0), &[a, b]);
            // Only a sum that reads the design has its lengths.
            let actual = g.validate(root).is_ok();
            let expected = reads && own == "TU";
            assert_eq!(actual, expected, "{own:?} {beside:?} {unread:?} {reads}");
        }
    }
}

/// Every other rule names its mistake before an unread part alone names its own.
#[test]
fn an_unread_part_alone_is_the_last_to_name_its_mistake() {
    let open = |name: &str| Type::f32([Dim::Var(name.into())]);
    let range = |name: &str, n| {
        let one = |name: &str, n| BoundedDim {
            name: name.into(),
            min: n,
            max: n,
        };
        Type::f32([Dim::Product(one(name, n), one("one", 1))])
    };
    let ports = "match operand types, arity and result ports";
    let common = "dimension ranges have no common value";
    for (own, text) in [(2, ports), (3, common)] {
        let mut g = AirBuilder::new();
        let x = weight(&mut g, range("T", own), 0);
        let root = g.region(&[], &[x]);
        // These ranges make the lengths of the addition equal, but they are
        // another part, and the first one may contradict the design.
        weight(&mut g, range("T", 2), 1);
        weight(&mut g, range("U", 2), 2);
        let a = weight(&mut g, open("T"), 3);
        let b = weight(&mut g, open("U"), 4);
        g.op(Op::builtin("add", open("T"), 0), &[a, b]);
        assert_eq!(g.validate(root), Err(Error::Invalid(text)));
        assert_eq!(g.encode_segment(root).map(drop), Err(Error::Invalid(text)));
    }
}

/// A wrong link has no place in any design, so no rule looks behind it.
#[test]
fn a_wrong_link_beside_several_designs_is_refused() {
    fn square(links: &[usize], regions: usize) -> mf_air::Row {
        mf_air::Row {
            kind: Kind::Op(Box::new(Op::builtin("square", Type::f32([]), 0))),
            links: links.to_vec(),
            regions,
            derivative: None,
        }
    }
    type Wrong = (&'static str, fn(&mut AirBuilder) -> usize);
    let wrong: [Wrong; 5] = [
        ("replace a dangling link", |g| g.push(square(&[99], 0))),
        ("replace a dangling link", |g| {
            g.push(square(&[usize::MAX], 0))
        }),
        ("replace a dangling link", |g| {
            let x = g.push(square(&[99], 0));
            g.push(square(&[x], 0))
        }),
        ("use explicit carry and delay instead of a cycle", |g| {
            let at = g.rows().len();
            g.push(square(&[at], 0))
        }),
        ("supply all child regions", |g| g.push(square(&[], 1))),
    ];
    for (text, wrong) in wrong {
        for designs in 1..4 {
            for first in [false, true] {
                let mut g = AirBuilder::new();
                if first {
                    wrong(&mut g);
                }
                let mut roots = vec![];
                for slot in 0..designs {
                    let x = weight(&mut g, Type::f32([]), slot);
                    roots.push(g.region(&[], &[x]))
                }
                if !first {
                    wrong(&mut g);
                }
                // One more part, so that there are parts to compare.
                weight(&mut g, Type::f32([]), 9);
                for root in roots {
                    assert_eq!(g.validate(root), Err(Error::Invalid(text)));
                    let sealed = g.encode_segment(root).map(drop);
                    assert_eq!(sealed, Err(Error::Invalid(text)));
                }
            }
        }
    }
}

/// An array with a zero in its shape has no elements, so it is never too large.
#[test]
fn an_empty_array_has_a_possible_size() {
    let huge = Dim::Lit(u32::MAX);
    let empty = || {
        let sizes = [&huge, &huge, &huge, &Dim::Lit(0)];
        Type::f32(sizes.map(Dim::clone))
    };
    let mut g = AirBuilder::new();
    let x = weight(&mut g, empty(), 0);
    let y = g.op(Op::builtin("square", empty(), 0), &[x]);
    let reshape = registry::lookup("reshape", 1).unwrap().clone();
    let short = Type::f32([Dim::Lit(0), Dim::Lit(3)]);
    let z = g.op(Op::new(reshape, short, [0, 0]), &[y]);
    let root = g.region(&[], &[x, y, z]);
    assert_eq!(g.validate(root), Ok(()));
    let mut g = AirBuilder::new();
    let x = weight(&mut g, Type::f32([huge.clone(), huge.clone(), huge]), 0);
    assert_eq!(g.validate(x), Err(Error::Limit));
}

/// A size that the declared ranges leave at zero counts as zero. If it may also be
/// another number, the array only needs a length that makes it empty.
#[test]
fn a_range_can_make_an_array_empty() {
    let range = |name: &str, min, max| BoundedDim {
        name: name.into(),
        min,
        max,
    };
    let product =
        |a: (u32, u32), b: (u32, u32)| Dim::Product(range("A", a.0, a.1), range("B", b.0, b.1));
    let length = || Dim::Var("A".into());
    let less = |a: Dim, b: Dim| Dim::Add(Box::new(a), Box::new(Dim::Scale(-1, Box::new(b))));
    let limit = Err(Error::Limit);
    let some = Err(Error::Invalid("ElementCount"));
    // The size, a range that a later row gives, and whether it is as empty as another
    // array.
    for (size, later, expected) in [
        (product((0, 0), (1, 1)), None, Ok(())),
        (product((0, 0), (0, 5)), None, Ok(())),
        (product((0, 1), (1, 1)), None, some.clone()),
        (product((0, 5), (1, 1)), Some((0, 0)), Ok(())),
        (product((0, 5), (1, 1)), Some((0, 1)), some.clone()),
        (length(), Some((0, 0)), Ok(())),
        (length(), Some((0, 1)), some.clone()),
        (Dim::Scale(7, Box::new(length())), Some((0, 0)), Ok(())),
        (length().floor_div(4).unwrap(), Some((0, 3)), Ok(())),
        (length().floor_div(4).unwrap(), Some((0, 4)), some.clone()),
        (
            Dim::Scale(4, Box::new(length())).modulo(2).unwrap(),
            None,
            Ok(()),
        ),
        (less(Dim::Lit(1), length()), Some((1, 1)), Ok(())),
        (less(Dim::Lit(1), length()), Some((0, 1)), some.clone()),
        (product((1, 5), (1, 1)), None, limit.clone()),
        (length(), Some((1, 5)), limit.clone()),
        (less(Dim::Lit(3), length()), Some((0, 2)), limit),
    ] {
        for (front, read) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut sizes = vec![Dim::Lit(u32::MAX), Dim::Lit(u32::MAX), Dim::Lit(2)];
            sizes.insert(if front { 0 } else { 3 }, size.clone());
            let mut g = AirBuilder::new();
            let x = weight(&mut g, Type::f32(sizes.clone()), 0);
            let mut yields = vec![x];
            if read {
                let reshape = registry::lookup("reshape", 1).unwrap().clone();
                let short = Type::f32([Dim::Lit(0), Dim::Lit(3)]);
                yields.push(g.op(Op::new(reshape, short, [0, 0]), &[x]));
            }
            if let Some((min, max)) = later {
                let one = range("one", 1, 1);
                let ty = Type::f32([Dim::Product(range("A", min, max), one)]);
                yields.push(weight(&mut g, ty, 1));
            }
            let root = g.region(&[], &yields);
            let expected = match &expected {
                Err(Error::Invalid(_)) if !read => &Ok(()),
                expected => expected,
            };
            assert_eq!(&g.validate(root), expected, "{sizes:?} {later:?}");
        }
    }
    // The other sizes still follow their own rules.
    let mut g = AirBuilder::new();
    let wrong = Dim::Product(range("C", 3, 2), range("D", 1, 1));
    let sizes = [product((0, 0), (1, 1)), wrong];
    let x = weight(&mut g, Type::f32(sizes), 0);
    let text = "bind each product factor to a finite ordered range";
    assert_eq!(g.validate(x), Err(Error::Invalid(text)));
}

/// The unread rows that read a design have its lengths. Those that read none give
/// nothing to the others and take nothing, with one design or with two.
#[test]
fn unread_rows_do_not_borrow_from_each_other() {
    let range = |name: &str, min, max| BoundedDim {
        name: name.into(),
        min,
        max,
    };
    let open = || Type::f32([Dim::Var("T".into())]);
    let two = || Type::f32([Dim::Lit(2)]);
    let fixed = || Type::f32([Dim::Product(range("T", 2, 2), range("one", 1, 1))]);
    let shape = Err(Error::Invalid(
        "match operand types, arity and result ports",
    ));
    let slot = Err(Error::Invalid(
        "an input or weight slot holds one value, read it with one type or use another slot",
    ));
    // Whether the sum reads the design, where the length is fixed, and the answer.
    for (attached, pin, expected) in [
        (true, "nowhere", &shape),
        (true, "in the design", &Ok(())),
        (true, "loose", &shape),
        (true, "with the sum", &Ok(())),
        (false, "nowhere", &shape),
        (false, "in the design", &shape),
        (false, "loose", &shape),
        (false, "attached", &shape),
        (false, "with the sum", &Ok(())),
        (true, "a slot of two sizes", &slot),
    ] {
        for (designs, front) in [(1, false), (1, true), (2, false), (2, true)] {
            let mut g = AirBuilder::new();
            if pin == "loose" && front {
                weight(&mut g, fixed(), 10);
            }
            let x = weight(&mut g, open(), 0);
            let y = weight(&mut g, two(), 1);
            let mut yields = vec![x, y];
            if pin == "in the design" {
                yields.push(weight(&mut g, fixed(), 10))
            }
            let root = g.region(&[], &yields);
            // The design keeps the answer that it has without the unread rows.
            let bare = expected.clone().and_then(|()| g.ordered(root));
            if designs == 2 {
                let z = weight(&mut g, Type::f32([]), 20);
                g.region(&[], &[z]);
            }
            if pin == "a slot of two sizes" {
                let a = weight(&mut g, two(), 10);
                let b = weight(&mut g, Type::f32([Dim::Lit(3)]), 10);
                g.op(
                    Op::builtin(
                        "tuple",
                        Type::Tuple(vec![two(), Type::f32([Dim::Lit(3)])]),
                        0,
                    ),
                    &[a, b],
                );
            } else {
                let (a, b) = if attached {
                    (x, y)
                } else {
                    let a = weight(&mut g, open(), 11);
                    (a, weight(&mut g, two(), 12))
                };
                let sum = g.op(Op::builtin("add", open(), 0), &[a, b]);
                if pin == "with the sum" {
                    let c = weight(&mut g, fixed(), 10);
                    let pair = Type::Tuple(vec![open(), fixed()]);
                    g.op(Op::builtin("tuple", pair, 0), &[sum, c]);
                }
            }
            if pin == "attached" {
                let c = weight(&mut g, fixed(), 10);
                let pair = Type::Tuple(vec![open(), fixed()]);
                g.op(Op::builtin("tuple", pair, 0), &[x, c]);
            }
            if pin == "loose" && !front {
                weight(&mut g, fixed(), 10);
            }
            let case = format!("attached {attached}, {pin}, {designs} designs");
            assert_eq!(&g.validate(root), expected, "{case}");
            assert_eq!(g.ordered(root), bare, "{case}");
        }
    }
}

/// The unread rows that read a design are checked like outputs of it: they have its
/// ranges, which have to agree with their own, and what its slots say.
#[test]
fn an_unread_row_has_the_lengths_of_the_design_it_reads() {
    let one = |name: &str, n| BoundedDim {
        name: name.into(),
        min: n,
        max: n,
    };
    let open = || Type::f32([Dim::Var("T".into())]);
    let lit = |n| Type::f32([Dim::Lit(n)]);
    let fixed = |n| Type::f32([Dim::Product(one("T", n), one("one", 1))]);
    let shape = Err(Error::Invalid(
        "match operand types, arity and result ports",
    ));
    let range = Err(Error::Invalid("dimension ranges have no common value"));
    // What the design reads as well, and what the unread row reads beside it.
    for (live, beside, expected) in [
        // T is 2 by its range.
        (vec![(fixed(2), 2)], lit(2), Ok(())),
        (vec![(fixed(3), 2)], lit(2), shape.clone()),
        // T is 2 because both reads of a slot have one size.
        (vec![(open(), 2), (lit(2), 2)], lit(2), Ok(())),
        (vec![(open(), 2), (lit(3), 2)], lit(2), shape.clone()),
        (vec![], lit(2), shape.clone()),
        // The new row says itself what T is.
        (vec![], fixed(2), Ok(())),
        (vec![(fixed(2), 2)], fixed(2), Ok(())),
        (vec![(fixed(2), 2)], fixed(3), range),
    ] {
        for (designs, front) in [(1, false), (1, true), (2, false), (2, true)] {
            for output in [false, true] {
                let mut g = AirBuilder::new();
                let beside_it = |g: &mut AirBuilder| {
                    let z = weight(g, Type::f32([]), 20);
                    g.region(&[], &[z]);
                };
                if designs == 2 && front {
                    beside_it(&mut g)
                }
                let x = weight(&mut g, open(), 0);
                let mut yields = vec![x];
                yields.extend(
                    live.iter()
                        .map(|(ty, slot)| weight(&mut g, ty.clone(), *slot)),
                );
                // The design keeps the answer that it has without the unread row.
                let mut bare = g.clone();
                let at = bare.region(&[], &yields);
                let bare = expected.clone().and_then(|()| bare.ordered(at));
                let mut root = (!output && !front).then(|| g.region(&[], &yields));
                let y = weight(&mut g, beside.clone(), 1);
                let sum = g.op(Op::builtin("add", open(), 0), &[x, y]);
                if output {
                    yields.push(sum)
                }
                let root = *root.get_or_insert_with(|| g.region(&[], &yields));
                if designs == 2 && !front {
                    beside_it(&mut g)
                }
                let case = format!("{live:?} {beside:?} {designs} {front} {output}");
                assert_eq!(g.validate(root), expected, "{case}");
                if !output {
                    assert_eq!(g.ordered(root), bare, "{case}");
                }
            }
        }
    }
}

/// A slot of the design makes a length zero for the unread rows too. Their array has
/// too many elements unless it is empty.
#[test]
fn an_unread_row_knows_what_the_slots_of_the_design_say() {
    let length = || Dim::Var("T".into());
    let open = || Type::f32([length()]);
    let most = || Dim::Lit(u32::MAX);
    let large = || Type::f32([Dim::Lit(2), most(), most(), length()]);
    for (size, expected) in [(0, Ok(())), (3, Err(Error::Limit))] {
        for output in [false, true] {
            let mut g = AirBuilder::new();
            let x = weight(&mut g, open(), 0);
            let y = weight(&mut g, Type::f32([Dim::Lit(size)]), 0);
            let z = weight(&mut g, large(), 1);
            let pair = Type::Tuple(vec![open(), large()]);
            let pair = g.op(Op::builtin("tuple", pair, 0), &[x, z]);
            let mut yields = vec![x, y];
            if output {
                yields.push(pair)
            }
            let root = g.region(&[], &yields);
            assert_eq!(g.validate(root), expected, "{size} {output}");
        }
    }
}

/// An unread row in a region that the design runs reads what only this region has. It
/// has the lengths of the design too, but the root cannot return it.
#[test]
fn an_unread_row_in_a_region_has_the_lengths_of_the_design() {
    let one = |name: &str, n| BoundedDim {
        name: name.into(),
        min: n,
        max: n,
    };
    let open = || Type::f32([Dim::Var("T".into())]);
    let two = || Type::f32([Dim::Lit(2)]);
    let shape = Err(Error::Invalid(
        "match operand types, arity and result ports",
    ));
    for (n, expected) in [(2, Ok(())), (3, shape)] {
        for beside in [false, true] {
            let mut g = AirBuilder::new();
            let x = weight(&mut g, open(), 0);
            let y = weight(&mut g, two(), 1);
            let fixed = Type::f32([Dim::Product(one("T", n), one("one", 1))]);
            let z = weight(&mut g, fixed, 2);
            let a = g.op(Op::builtin("param", open(), 0), &[]);
            let b = g.op(Op::builtin("param", two(), 1), &[]);
            g.op(Op::builtin("square", open(), 0), &[a]);
            g.op(Op::builtin("add", open(), 0), &[a, b]);
            let body = g.region(&[open(), two()], &[a]);
            let call = g.apply(Op::builtin("call", open(), 0), &[body], &[x, y]);
            let root = g.region(&[], &[call, z]);
            if beside {
                let other = weight(&mut g, Type::f32([]), 20);
                g.region(&[], &[other]);
            }
            assert_eq!(g.validate(root), expected, "{n} {beside}");
        }
    }
}

/// The part that an edit brings may have an unread row that is right only with a
/// length of the rows that stay.
#[test]
fn an_unread_row_of_an_edit_has_the_lengths_of_the_rows_that_stay() {
    let one = |name: &str, n| BoundedDim {
        name: name.into(),
        min: n,
        max: n,
    };
    let open = || Type::f32([Dim::Var("T".into())]);
    let fixed = |n| Type::f32([Dim::Product(one("T", n), one("one", 1))]);
    let shape = Err(Error::Invalid(
        "match operand types, arity and result ports",
    ));
    for (n, expected) in [(2, Ok(())), (3, shape)] {
        let kept = |g: &mut AirBuilder| weight(g, fixed(n), 9);
        let new = |g: &mut AirBuilder| {
            let x = weight(g, open(), 0);
            let y = weight(g, Type::f32([Dim::Lit(2)]), 1);
            g.op(Op::builtin("add", open(), 0), &[x, y]);
            x
        };
        let mut g = AirBuilder::new();
        let ids = [kept(&mut g), weight(&mut g, open(), 5)];
        let root = g.region(&[], &ids);
        let mut arena = Arena::default();
        let id = arena.intern(&g, root).unwrap();
        let mut finished = AirBuilder::new();
        let ids = [kept(&mut finished), new(&mut finished)];
        let root = finished.region(&[], &ids);
        assert_eq!(finished.validate(root), expected);
        let mut g = AirBuilder::new();
        let at = new(&mut g);
        let edited = arena.replace(id, &[1], (&g, at));
        assert_eq!(edited.clone().map(drop), expected);
        if let Ok(next) = edited {
            assert_eq!(arena.se_root(next), finished.ordered(root));
        }
    }
}

/// What the declared ranges say about a size counts wherever the size counts.
/// A size is from zero to the greatest `u64`.
#[test]
fn a_range_decides_a_size_in_every_rule() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Answer {
        Zero,
        Open,
        Never,
        /// The array is empty, or it has too many bytes.
        OrZero,
        /// It always has.
        Large,
    }
    use Answer::*;
    let length = || Dim::Var("T".into());
    let times = |n: i64, d: Dim| Dim::Scale(n, Box::new(d));
    let plus = |a: Dim, b: Dim| Dim::Add(Box::new(a), Box::new(b));
    let less = |n: u32| times(-1, Dim::Lit(n));
    let power = |n: u32, d: Dim| times(1 << (n / 2), times(1 << (n - n / 2), d));
    let array = |sizes: &[Dim]| Type::f32(sizes.to_vec());
    let never = Err(Error::Invalid(
        "no lengths within the declared ranges give every array possible sizes, change a size or a range",
    ));
    let axis = Err(Error::Invalid("EmptyAxis"));
    let count = Err(Error::Invalid("ElementCount"));
    let large = Err(Error::Limit);
    let word = |name: &str| registry::lookup(name, 1).unwrap().clone();
    for (size, range, kind) in [
        (length(), None, Open),
        (length(), Some((0, 0)), Zero),
        (times(-1, length()), None, Zero),
        (times(-1, length()), Some((0, 3)), Zero),
        (times(-1, length()), Some((1, 3)), Never),
        (plus(Dim::Lit(1), times(-1, length())), Some((0, 3)), Open),
        (plus(Dim::Lit(1), times(-1, length())), Some((1, 3)), Zero),
        (plus(Dim::Lit(1), times(-1, length())), Some((2, 3)), Never),
        (length().floor_div(4).unwrap(), Some((1, 3)), Zero),
        (length().floor_div(4).unwrap(), Some((1, 4)), Open),
        (times(4, length()).modulo(2).unwrap(), None, Zero),
        // Close to the greatest size, and sums of parts far above it.
        (
            plus(
                power(64, length()),
                times(-1, power(64, length().modulo(2).unwrap())),
            ),
            Some((0, 3)),
            Zero,
        ),
        // Not even one element of so many bytes has a place, only none of them.
        (power(63, length()), Some((0, 2)), OrZero),
        (power(64, length()), Some((0, 1)), Zero),
        (power(64, length()), Some((1, 2)), Never),
        (plus(power(64, length()), less(1)), Some((0, 1)), Large),
        (plus(power(64, length()), less(1)), Some((2, 3)), Never),
        (
            plus(power(64, length()), power(64, less(1))),
            Some((1, 2)),
            Zero,
        ),
        (
            plus(power(64, length()), power(64, less(1))),
            Some((2, 3)),
            Never,
        ),
    ] {
        for (rule, expected) in [
            (
                "alone",
                [&Ok(()), &Ok(()), &never, &Ok(()), &large][kind as usize],
            ),
            (
                "unread",
                [&Ok(()), &Ok(()), &never, &Ok(()), &large][kind as usize],
            ),
            (
                "huge",
                [&Ok(()), &Ok(()), &large, &Ok(()), &large][kind as usize],
            ),
            ("reshape", if kind == Zero { &Ok(()) } else { &count }),
            (
                "roll",
                [&axis, &Ok(()), &never, &large, &large][kind as usize],
            ),
            (
                "reduce_max",
                [&axis, &Ok(()), &never, &large, &large][kind as usize],
            ),
            (
                "reduce_sum",
                [&Ok(()), &Ok(()), &never, &Ok(()), &large][kind as usize],
            ),
        ] {
            let mut g = AirBuilder::new();
            let mut constant = |ty: Type| g.op(Op::builtin("const", ty, 0), &[]);
            let huge = Dim::Lit(u32::MAX);
            let sizes = match rule {
                "huge" => vec![Dim::Lit(2), huge.clone(), huge, size.clone()],
                _ => vec![Dim::Lit(3), size.clone()],
            };
            let x = constant(array(&sizes));
            let start = constant(array(&sizes[..1]));
            let mut yields = vec![x];
            match rule {
                "unread" => yields = vec![start],
                "reshape" => {
                    let empty = array(&[Dim::Lit(0)]);
                    yields = vec![g.op(Op::new(word(rule), empty, [0, 0]), &[x])]
                }
                "roll" => yields = vec![g.op(Op::new(word(rule), array(&sizes), [1, 0]), &[x])],
                "reduce_max" => {
                    yields = vec![g.op(Op::new(word(rule), array(&sizes[..1]), [2, 0]), &[x])]
                }
                "reduce_sum" => {
                    let op = Op::new(word(rule), array(&sizes[..1]), [2, 0]);
                    yields = vec![g.op(op, &[x, start])]
                }
                _ => (),
            }
            if let Some((min, max)) = range {
                let [t, one] =
                    [("T", min, max), ("one", 1, 1)].map(|(name, min, max)| BoundedDim {
                        name: name.into(),
                        min,
                        max,
                    });
                let ty = array(&[Dim::Product(t, one)]);
                let pin = g.op(Op::builtin("const", ty.clone(), 0), &[]);
                if rule == "unread" {
                    let pair = Type::Tuple(vec![array(&sizes), ty]);
                    g.op(Op::builtin("tuple", pair, 0), &[x, pin]);
                } else {
                    yields.push(pin)
                }
            }
            let root = g.region(&[], &yields);
            assert_eq!(&g.validate(root), expected, "{rule} {size:?} {range:?}");
        }
    }
}

/// A length is one number in the whole design, so all arrays and slots have to be
/// possible with the same one.
#[test]
fn all_sizes_are_possible_together() {
    let length = |name: &str| Dim::Var(name.into());
    // The number less or plus a length.
    let sum = |n: i64, factor: i64, name: &str| {
        let n = Dim::Scale(n, Box::new(Dim::Lit(1)));
        Dim::Add(
            Box::new(n),
            Box::new(Dim::Scale(factor, Box::new(length(name)))),
        )
    };
    let never = Err(Error::Invalid(
        "no lengths within the declared ranges give every array possible sizes, change a size or a range",
    ));
    let axis = Err(Error::Invalid("EmptyAxis"));
    let count = Err(Error::Invalid("ElementCount"));
    // The sizes of the first array, one of another array, whether one slot holds
    // `T` and `U`, and the answer to a roll and to a shape without elements.
    for (first, other, slot, rolled, empty) in [
        (vec![length("T")], length("T"), false, Ok(()), &count),
        (vec![length("T")], sum(1, -1, "T"), false, Ok(()), &count),
        (
            vec![length("T")],
            sum(0, -1, "T"),
            false,
            axis.clone(),
            &Ok(()),
        ),
        (
            vec![length("T"), sum(0, -1, "T")],
            length("T"),
            false,
            axis.clone(),
            &Ok(()),
        ),
        (
            vec![length("T"), sum(1, -1, "T")],
            length("T"),
            false,
            Ok(()),
            &Ok(()),
        ),
        (
            vec![length("T"), sum(2, -1, "T")],
            length("T"),
            false,
            Ok(()),
            &count,
        ),
        (
            vec![sum(-2, 1, "T")],
            sum(1, -1, "T"),
            false,
            never.clone(),
            &count,
        ),
        (
            vec![sum(-2, 1, "T"), sum(1, -1, "T")],
            length("T"),
            false,
            never.clone(),
            &count,
        ),
        (
            vec![sum(-2, 1, "T")],
            sum(1, -1, "U"),
            false,
            Ok(()),
            &count,
        ),
        (
            vec![sum(-2, 1, "T")],
            sum(1, -1, "U"),
            true,
            never.clone(),
            &count,
        ),
    ] {
        for rule in ["roll", "reshape"] {
            for front in [false, true] {
                let mut g = AirBuilder::new();
                let mut constant = |sizes: &[Dim]| {
                    let ty = Type::f32(sizes.to_vec());
                    g.op(Op::builtin("const", ty, 0), &[])
                };
                let mut yields = vec![];
                if front {
                    yields.push(constant(std::slice::from_ref(&other)))
                }
                let x = constant(&first);
                if !front {
                    yields.push(constant(std::slice::from_ref(&other)))
                }
                let (shape, expected) = match rule {
                    "roll" => (first.clone(), &rolled),
                    _ => (vec![Dim::Lit(0)], empty),
                };
                let def = registry::lookup(rule, 1).unwrap().clone();
                yields.push(g.op(Op::new(def, Type::f32(shape), [0, 0]), &[x]));
                if slot {
                    yields.push(weight(&mut g, Type::f32([length("T")]), 0));
                    yields.push(weight(&mut g, Type::f32([length("U")]), 0));
                }
                let root = g.region(&[], &yields);
                assert_eq!(
                    &g.validate(root),
                    expected,
                    "{rule} {first:?} {other:?} {slot}"
                );
            }
        }
    }
}

/// Two reads of one slot have one size. What this says about a length counts for
/// every rule that asks for a zero, as a declared range does.
#[test]
fn a_slot_decides_a_size_in_every_rule() {
    let length = |name: &str| Dim::Var(name.into());
    let times = |n: i64, name: &str| Dim::Scale(n, Box::new(length(name)));
    let next = |name: &str| Dim::Add(Box::new(length(name)), Box::new(Dim::Lit(1)));
    let axis = Err(Error::Invalid("EmptyAxis"));
    let count = Err(Error::Invalid("ElementCount"));
    let limit = Err(Error::Limit);
    let slot = Err(Error::Invalid(
        "an input or weight slot holds one value, read it with one type or use another slot",
    ));
    let word = |name: &str| registry::lookup(name, 1).unwrap().clone();
    let (t, u) = (|| length("T"), || length("U"));
    // The sizes in each slot, whether another design has them, and whether they make
    // `T` zero.
    for (slots, beside, zero) in [
        (vec![[t(), times(2, "T")]], false, Some(true)),
        (vec![[t(), times(2, "T")]], true, Some(false)),
        (vec![[t(), u()], [u(), times(3, "T")]], false, Some(true)),
        (vec![[t(), u()], [next("U"), next("T")]], false, Some(false)),
        (
            vec![[t(), times(2, "U")], [t(), times(3, "U")]],
            false,
            Some(true),
        ),
        (vec![[t(), Dim::Lit(0)]], false, Some(true)),
        (
            vec![[t(), u().modulo(2).unwrap()], [u(), times(4, "V")]],
            false,
            Some(true),
        ),
        (vec![[next("T"), u()]], false, Some(false)),
        (vec![[t(), next("T")]], false, None),
    ] {
        for (rule, zero_answer, open_answer) in [
            ("alone", &Ok(()), &Ok(())),
            ("huge", &Ok(()), &Ok(())),
            ("reshape", &Ok(()), &count),
            ("roll", &axis, &Ok(())),
            ("reduce_max", &axis, &Ok(())),
            ("reduce_sum", &Ok(()), &Ok(())),
        ] {
            for front in [false, true] {
                let mut g = AirBuilder::new();
                let mut reads = vec![];
                let read = |g: &mut AirBuilder| -> Vec<usize> {
                    let slots = slots.iter().zip(0..);
                    let reads = slots.flat_map(|(sizes, at)| sizes.iter().map(move |d| (d, at)));
                    reads
                        .map(|(d, at)| weight(g, Type::f32([d.clone()]), at))
                        .collect()
                };
                if front {
                    reads = read(&mut g)
                }
                let constant = |g: &mut AirBuilder, sizes: Vec<Dim>| {
                    g.op(Op::builtin("const", Type::f32(sizes), 0), &[])
                };
                let sizes = match rule {
                    "huge" => vec![Dim::Lit(2), Dim::Lit(u32::MAX), Dim::Lit(u32::MAX), t()],
                    _ => vec![Dim::Lit(3), t()],
                };
                let x = constant(&mut g, sizes.clone());
                let short = Type::f32(sizes[..1].to_vec());
                let y = match rule {
                    "reshape" => g.op(Op::new(word(rule), Type::f32([Dim::Lit(0)]), [0, 0]), &[x]),
                    "roll" => g.op(Op::new(word(rule), Type::f32(sizes), [1, 0]), &[x]),
                    "reduce_max" => g.op(Op::new(word(rule), short, [2, 0]), &[x]),
                    "reduce_sum" => {
                        let start = constant(&mut g, sizes[..1].to_vec());
                        g.op(Op::new(word(rule), short, [2, 0]), &[x, start])
                    }
                    _ => x,
                };
                if !front {
                    reads = read(&mut g)
                }
                let mut yields = vec![y];
                if beside {
                    g.region(&[], &reads);
                } else {
                    yields.extend(reads)
                }
                let root = g.region(&[], &yields);
                let expected = match zero {
                    Some(true) => zero_answer,
                    Some(false) => open_answer,
                    // The mistake of the slot is the first one, or the plain size is.
                    None if rule == "huge" => &limit,
                    None if rule == "reshape" => open_answer,
                    None => &slot,
                };
                assert_eq!(&g.validate(root), expected, "{rule} {slots:?} {beside}");
            }
        }
    }
}

/// Two sizes match if they are the same number for all lengths that the ranges and the
/// slots of the design allow, wherever a rule compares them.
#[test]
fn sizes_match_by_what_the_slots_and_the_ranges_say() {
    let v = |name: &str| Dim::Var(name.into());
    let (t, u) = (|| v("T"), || v("U"));
    let twice = |d: Dim| Dim::Scale(2, Box::new(d));
    let next = |d: Dim| Dim::Add(Box::new(d), Box::new(Dim::Lit(1)));
    let most = || Dim::Scale(1, Box::new(Dim::Lit(u32::MAX)));
    let range = |name: &str, min, max| BoundedDim {
        name: name.into(),
        min,
        max,
    };
    let within = |min, max| Dim::Product(range("T", min, max), range("one", 1, 1));
    // The sizes in each slot, the two sizes to compare, and whether they are the same.
    let cases = [
        (vec![], t(), Dim::Lit(2), false),
        (vec![vec![t(), Dim::Lit(2)]], t(), Dim::Lit(2), true),
        (vec![vec![t(), Dim::Lit(3)]], t(), Dim::Lit(2), false),
        (vec![vec![t(), u()]], t(), u(), true),
        (vec![vec![t(), u()]], next(t()), next(u()), true),
        (vec![vec![t(), u()]], t(), next(u()), false),
        // Through two slots.
        (
            vec![vec![t(), u()], vec![u(), Dim::Lit(2)]],
            t(),
            Dim::Lit(2),
            true,
        ),
        (
            vec![vec![t(), twice(u())]],
            next(t()),
            next(twice(u())),
            true,
        ),
        (vec![vec![t(), twice(u())]], t(), u(), false),
        // T is zero.
        (vec![vec![t(), twice(t())]], next(t()), Dim::Lit(1), true),
        // Without a slot.
        (
            vec![vec![within(1, 3)]],
            t().floor_div(4).unwrap(),
            Dim::Lit(0),
            true,
        ),
        (
            vec![vec![within(1, 4)]],
            t().floor_div(4).unwrap(),
            Dim::Lit(0),
            false,
        ),
        // The greatest number, which an old format uses for something else. No other
        // length is left for the array f32[T].
        (vec![vec![t(), most()]], t(), most(), false),
    ];
    let word = |name: &str| registry::lookup(name, 1).unwrap().clone();
    let n = || Dim::Lit(5);
    for (slots, a, b, same) in &cases {
        for rule in [
            "add",
            "lt",
            "where",
            "neg",
            "matmul",
            "reduce_sum",
            "roll",
            "broadcast",
            "transpose",
            "reshape",
            "proj",
            "call",
            "cond",
            "while",
            "scan",
            "param",
        ] {
            for (beside, front) in [(false, false), (false, true), (true, false)] {
                let mut g = AirBuilder::new();
                let reads = |g: &mut AirBuilder| -> Vec<usize> {
                    let sizes = slots.iter().zip(0..);
                    let sizes = sizes.flat_map(|(s, at)| s.iter().map(move |d| (d, at)));
                    sizes
                        .map(|(d, at)| weight(g, Type::f32([d.clone()]), at))
                        .collect()
                };
                let mut yields = vec![];
                if front && !beside {
                    yields = reads(&mut g)
                }
                let ty = |sizes: &[&Dim]| {
                    Type::f32(sizes.iter().map(|&d| d.clone()).collect::<Vec<_>>())
                };
                let (one, other) = (ty(&[a]), ty(&[b]));
                let x = weight(&mut g, one.clone(), 100);
                let y = weight(&mut g, other.clone(), 101);
                let body = |g: &mut AirBuilder, param: &Type, back: &Type| {
                    let p = g.op(Op::builtin("param", param.clone(), 0), &[]);
                    let p = g.op(Op::builtin("neg", back.clone(), 0), &[p]);
                    g.region(std::slice::from_ref(&one), &[p])
                };
                let ok = |g: &mut AirBuilder| g.op(Op::builtin("const", Type::boolean(), 1), &[]);
                let new = |name: &str, ty: Type, w: u32| Op::new(word(name), ty, [w, 0]);
                let z = match rule {
                    "add" | "lt" => g.op(new(rule, one.clone(), 0), &[x, y]),
                    "where" => g.op(new(rule, one.clone(), 0), &[y, x, y]),
                    "neg" => g.op(new(rule, other.clone(), 0), &[x]),
                    "matmul" => {
                        let l = weight(&mut g, ty(&[&n(), a]), 102);
                        let r = weight(&mut g, ty(&[b, &n()]), 103);
                        let start = weight(&mut g, ty(&[&n(), &n()]), 104);
                        g.op(new(rule, ty(&[&n(), &n()]), 0), &[l, r, start])
                    }
                    "reduce_sum" => {
                        let l = weight(&mut g, ty(&[&n(), a]), 102);
                        g.op(new(rule, one.clone(), 1), &[l, y])
                    }
                    "roll" => {
                        let l = weight(&mut g, ty(&[&n(), a]), 102);
                        g.op(new(rule, ty(&[&n(), b]), 0), &[l])
                    }
                    "broadcast" => g.op(new(rule, ty(&[&n(), b]), 1), &[x]),
                    "transpose" => {
                        let l = weight(&mut g, ty(&[&n(), a]), 102);
                        g.op(new(rule, ty(&[b, &n()]), 1), &[l])
                    }
                    "reshape" => {
                        let l = weight(&mut g, ty(&[&n(), a]), 102);
                        g.op(new(rule, ty(&[b, &n()]), 0), &[l])
                    }
                    "proj" => {
                        let pair = Type::Tuple(vec![one.clone(), other.clone()]);
                        let pair = g.op(Op::builtin("tuple", pair, 0), &[x, y]);
                        g.op(new(rule, other.clone(), 0), &[pair])
                    }
                    "call" => {
                        let r = body(&mut g, &one, &one);
                        g.apply(Op::builtin("call", one.clone(), 0), &[r], &[y])
                    }
                    "param" => {
                        let r = body(&mut g, &other, &other);
                        g.apply(Op::builtin("call", other.clone(), 0), &[r], &[x])
                    }
                    "cond" => {
                        let l = body(&mut g, &one, &one);
                        let r = body(&mut g, &one, &one);
                        let c = ok(&mut g);
                        let mut op = Op::builtin("cond", other.clone(), 0);
                        op.control = Some(Control::Cond);
                        g.apply(op, &[l, r], &[c, x])
                    }
                    "while" => {
                        let c = ok(&mut g);
                        let test = g.region(std::slice::from_ref(&one), &[c]);
                        let r = body(&mut g, &one, &one);
                        let mut op = Op::builtin("while", other.clone(), 0);
                        op.control = Some(Control::While {
                            maximum: 2,
                            carry: 1,
                        });
                        g.apply(op, &[test, r], &[x])
                    }
                    _ => {
                        let l = weight(&mut g, ty(&[a, &n()]), 102);
                        let item = ty(&[&n()]);
                        let p = g.op(Op::builtin("param", item.clone(), 0), &[]);
                        let q = g.op(Op::builtin("param", item.clone(), 1), &[]);
                        let r = g.region(&[item.clone(), item.clone()], &[p, q]);
                        let start = weight(&mut g, item.clone(), 103);
                        let out = Type::Tuple(vec![item, ty(&[b, &n()])]);
                        let mut op = Op::builtin("scan", out, 0);
                        op.control = Some(Control::Scan {
                            steps: b.clone(),
                            axis: 0,
                            reverse: false,
                            carry: 1,
                        });
                        g.apply(op, &[r], &[start, l])
                    }
                };
                if !front && !beside {
                    yields = reads(&mut g)
                }
                yields.extend([x, y, z]);
                let root = g.region(&[], &yields);
                if beside {
                    // What another design says does not count.
                    let other = reads(&mut g);
                    g.region(&[], &other);
                }
                let known = *same && !(beside && !slots.is_empty());
                let case = format!("{slots:?} {a:?} {b:?} {rule} {beside} {front}");
                assert_eq!(g.validate(root).is_ok(), known, "{case}");
            }
        }
    }
}

/// A reshape keeps the number of elements. It may split a size, and join two lengths
/// that have a finite range.
#[test]
fn a_reshape_compares_the_numbers_of_elements() {
    let (t, u) = (Dim::Var("T".into()), Dim::Var("U".into()));
    let range = |name: &str| BoundedDim {
        name: name.into(),
        min: 0,
        max: 3,
    };
    let times = |n: i64, d: &Dim| Dim::Scale(n, Box::new(d.clone()));
    let area = Dim::Product(range("T"), range("U"));
    let v = Dim::Var("V".into());
    let twice_more = Dim::Add(Box::new(times(2, &t)), Box::new(Dim::Lit(2)));
    let more = |d: &Dim| Dim::Add(Box::new(d.clone()), Box::new(Dim::Lit(1)));
    let wide = || Dim::Lit(1 << 31);
    let large = times(1 << 31, &times(1 << 32, &t));
    let one = Dim::Product(range("T"), range("T"));
    let far = times(1 << 32, &times(1 << 31, &more(&t)));
    let count = Err(Error::Invalid("ElementCount"));
    for (from, to, slot, expected) in [
        (
            vec![times(2, &t)],
            vec![Dim::Lit(2), t.clone()],
            None,
            Ok(()),
        ),
        (
            vec![times(6, &t)],
            vec![Dim::Lit(3), times(2, &t)],
            None,
            Ok(()),
        ),
        (
            vec![times(2, &t)],
            vec![Dim::Lit(3), t.clone()],
            None,
            count.clone(),
        ),
        (
            vec![u.clone()],
            vec![Dim::Lit(2), t.clone()],
            None,
            count.clone(),
        ),
        (
            vec![u.clone()],
            vec![Dim::Lit(2), t.clone()],
            Some([u.clone(), times(2, &t)]),
            Ok(()),
        ),
        (vec![area.clone()], vec![t.clone(), u.clone()], None, Ok(())),
        (
            vec![times(2, &area)],
            vec![u.clone(), Dim::Lit(2), t.clone()],
            None,
            Ok(()),
        ),
        (
            vec![area.clone()],
            vec![t.clone(), t.clone()],
            None,
            count.clone(),
        ),
        // Factors that are sums: (T + 1) U = T U + U.
        (
            vec![more(&t), u.clone()],
            vec![Dim::Add(Box::new(area.clone()), Box::new(u.clone()))],
            None,
            Ok(()),
        ),
        (
            vec![more(&t), u.clone()],
            vec![Dim::Add(Box::new(area.clone()), Box::new(t.clone()))],
            None,
            count.clone(),
        ),
        // The same product of lengths without a range, also for three of them.
        (
            vec![times(2, &t), u.clone()],
            vec![
                t.clone(),
                Dim::Add(Box::new(u.clone()), Box::new(u.clone())),
            ],
            None,
            Ok(()),
        ),
        (
            vec![times(2, &more(&t)), u.clone(), times(3, &v)],
            vec![v.clone(), Dim::Lit(3), u.clone(), twice_more],
            None,
            Ok(()),
        ),
        (
            vec![more(&t), u.clone()],
            vec![more(&t), t.clone()],
            None,
            count.clone(),
        ),
        (
            vec![times(1 << 40, &t), times(1 << 40, &u)],
            vec![times(1 << 40, &u), times(1 << 40, &t)],
            None,
            Ok(()),
        ),
        // Three factors.
        (
            vec![area, more(&t)],
            vec![more(&t), t.clone(), t.clone()],
            None,
            count.clone(),
        ),
        // The numbers are far above the greatest size.
        (
            vec![Dim::Lit(3), large],
            vec![Dim::Lit(0)],
            None,
            count.clone(),
        ),
        (
            vec![far.clone(), far.clone()],
            vec![Dim::Lit(0)],
            None,
            count.clone(),
        ),
        (
            vec![far.clone(), far],
            vec![Dim::Lit(7), Dim::Lit(0)],
            Some([one.clone(), one]),
            count,
        ),
        (
            vec![wide(), t.clone()],
            vec![t.clone(), wide()],
            None,
            Ok(()),
        ),
    ] {
        for back in [false, true] {
            let (from, to) = if back { (&to, &from) } else { (&from, &to) };
            let mut g = AirBuilder::new();
            let x = weight(&mut g, Type::f32(from.clone()), 0);
            let reshape = registry::lookup("reshape", 1).unwrap().clone();
            let mut yields = vec![
                x,
                g.op(Op::new(reshape, Type::f32(to.clone()), [0, 0]), &[x]),
            ];
            for size in slot.iter().flatten() {
                yields.push(weight(&mut g, Type::f32([size.clone()]), 1))
            }
            let root = g.region(&[], &yields);
            assert_eq!(g.validate(root), expected, "{from:?} {to:?}");
        }
    }
    // T, U and 2 V are the same. The addition needs that, and the reshape still holds.
    let mut g = AirBuilder::new();
    let twice = |d: &Dim| Type::f32([times(2, d)]);
    let tied = [Type::f32([t.clone()]), Type::f32([u.clone()]), twice(&v)];
    let mut yields = tied.clone().map(|ty| weight(&mut g, ty, 0)).to_vec();
    yields.push(g.op(
        Op::builtin("add", tied[0].clone(), 0),
        &[yields[0], yields[1]],
    ));
    let x = weight(&mut g, Type::f32([u.clone(), times(2, &v)]), 1);
    let reshape = registry::lookup("reshape", 1).unwrap().clone();
    let to = Type::f32([times(2, &u), v.clone()]);
    yields.push(g.op(Op::new(reshape, to, [0, 0]), &[x]));
    let root = g.region(&[], &yields);
    assert_eq!(g.validate(root), Ok(()));
}
