//! The harness reads the tables of a proposal strictly and answers the same
//! for the same design.
use mf_air::registry;
use mf_types::ErrorCode;
use mf_wire::Message;
use mf_wire::record::*;
use proposal_harness::{GRAPH, LEARNING, TABLES, UNKNOWN_OPERATION, answer, check};

fn dim(kind: DimensionKind) -> Dimension {
    Dimension {
        kind: Some(kind as i32),
        ..Default::default()
    }
}
fn tensor(element: ElementType, dimensions: &[u32]) -> ValueType {
    ValueType {
        kind: Some(ValueKind::Tensor as i32),
        element: Some(element as i32),
        dimensions: dimensions.to_vec(),
        ..Default::default()
    }
}
fn node(operation: &str, setting: u64, operands: &[u32]) -> Node {
    Node {
        operation: Some(operation.into()),
        version: Some(1),
        r#type: Some(0),
        setting: Some(setting),
        operands: operands.to_vec(),
        ..Default::default()
    }
}
/// x + y over f32[T], with the inputs in slots 0 and 1.
fn add() -> Proposal {
    Proposal {
        dimensions: vec![Dimension {
            name: Some("T".into()),
            ..dim(DimensionKind::Variable)
        }],
        types: vec![tensor(ElementType::F32, &[0])],
        nodes: vec![
            node("input", 0, &[]),
            node("input", 1, &[]),
            node("add", 0, &[0, 1]),
        ],
        regions: vec![Region {
            parameters: vec![],
            results: vec![2],
        }],
        root: Some(0),
        ..Default::default()
    }
}
fn refused(change: impl Fn(&mut Proposal), code: ErrorCode, why: &str) {
    let mut p = add();
    change(&mut p);
    match answer(Message::Proposal(p)) {
        Message::Failure { code: c, detail } => {
            assert_eq!(c, code, "{detail}");
            assert!(detail.contains(why), "{detail} does not say {why}");
        }
        other => panic!("{why}: {other:?}"),
    }
}

#[test]
fn one_design_has_one_answer() {
    let first = check(&add()).unwrap();
    // Worked out by hand from the framing rules, not taken from this program.
    let root: String = first
        .test_root()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        root,
        "41d7325edb042d6981b035e69cf0ef42e903ae7e7708ef6103c60a9c30592c52"
    );
    let mut moved = add();
    moved.nodes = vec![
        node("add", 0, &[2, 1]),
        node("input", 1, &[]),
        node("input", 0, &[]),
    ];
    moved.regions[0].results = vec![0];
    assert_eq!(check(&moved).unwrap(), first);
    let mut swapped = add();
    swapped.nodes[2].operands = vec![1, 0];
    let swapped = check(&swapped).unwrap();
    assert_ne!(swapped.test_form, first.test_form);
    assert_ne!(swapped.test_root, first.test_root);
}

#[test]
fn a_design_outside_the_profile_gets_no_root() {
    let mut p = add();
    p.types[0] = tensor(ElementType::F64, &[0]);
    let a = check(&p).unwrap();
    assert!(a.test_form.is_some() && a.test_root.is_none());
    assert!(a.note().contains("no root in this profile"));
}

/// A node without a reader is judged by the graph library, not by the tables.
#[test]
fn a_node_without_a_reader_changes_no_answer() {
    let mut short = add();
    short.regions[0].results[0] = 1;
    let mut alone = short.clone();
    alone.nodes = vec![node("input", 1, &[])];
    alone.regions[0].results[0] = 0;
    assert_eq!(check(&short).unwrap(), check(&alone).unwrap());
}

#[test]
fn tables_are_read_strictly() {
    refused(|p| p.nodes[2].operands[0] = 9, TABLES, "node 9");
    refused(|p| p.nodes[2].operands[0] = 2, TABLES, "depends on itself");
    refused(
        |p| p.regions.push(p.regions[0].clone()),
        TABLES,
        "region 1 is never used",
    );
    refused(|p| p.root = Some(1), TABLES, "region 1");
    refused(
        |p| p.types.push(p.types[0].clone()),
        TABLES,
        "type 1 is never used",
    );
    refused(|p| p.types[0].dimensions[0] = 1, TABLES, "dimension 1");
    refused(
        |p| p.types[0].name = Some("x".into()),
        TABLES,
        "does not use",
    );
    refused(|p| p.dimensions[0].number = Some(3), TABLES, "does not use");
    refused(
        |p| p.dimensions[0].kind = Some(DimensionKind::Literal as i32),
        TABLES,
        "misses",
    );
    refused(
        |p| p.nodes[2].definition = Some(0),
        TABLES,
        "names one operation",
    );
    refused(
        |p| p.nodes[2].version = Some(2),
        UNKNOWN_OPERATION,
        "add version 2",
    );
    refused(
        |p| p.nodes[2].operation = Some("plus".into()),
        UNKNOWN_OPERATION,
        "plus",
    );
    refused(
        |p| {
            p.nodes[2].operands.pop();
            p.nodes.swap_remove(1);
            p.nodes[1].operands = vec![0];
            p.regions[0].results = vec![1];
        },
        GRAPH,
        "region 0",
    );
    refused(
        |p| {
            p.learning = Some(Learning {
                model: Some(0),
                ..Default::default()
            })
        },
        LEARNING,
        "not checked",
    );
}

#[test]
fn small_tables_cannot_grow_into_large_designs() {
    refused(
        |p| {
            for i in 0..60 {
                p.dimensions.push(Dimension {
                    left: Some(i),
                    right: Some(i),
                    ..dim(DimensionKind::Add)
                });
            }
            p.types[0].dimensions = vec![60];
        },
        TABLES,
        "too large",
    );
    refused(
        |p| {
            for i in 0..60 {
                p.types.push(ValueType {
                    kind: Some(ValueKind::Tuple as i32),
                    parts: vec![i, i],
                    ..Default::default()
                });
            }
        },
        TABLES,
        "too large",
    );
}

/// The written out types of a design may have 2^22 entries together. Each row
/// counts once, also with an unread node or with a node that only a signal reads.
#[test]
fn an_unread_node_counts_only_itself() {
    const LIMIT: usize = 1 << 22;
    // One entry, and one with 32 dimensions.
    let mut p = Proposal {
        dimensions: vec![Dimension {
            number: Some(1),
            ..dim(DimensionKind::Literal)
        }],
        types: vec![
            tensor(ElementType::F32, &[]),
            tensor(ElementType::F32, &[0; 32]),
        ],
        nodes: vec![
            node("input", 0, &[]),
            Node {
                r#type: Some(1),
                ..node("input", 1, &[])
            },
            node("const", 0, &[]),
        ],
        regions: vec![Region::default()],
        root: Some(0),
        ..Default::default()
    };
    let mut total = 1 + (1 + 33) + (1 + 33 + 1);
    let mut call = |p: &mut Proposal, parameters: Vec<u32>| {
        let size = |&t: &u32| if t == 0 { 1 } else { 33 };
        total += parameters.iter().map(size).sum::<usize>() + 1;
        let body = p.regions.len() as u32;
        p.regions[0].results.push(p.nodes.len() as u32);
        p.nodes.push(Node {
            regions: vec![body],
            ..node("call", 0, &parameters)
        });
        p.regions.push(Region {
            parameters,
            results: vec![2],
        });
        total
    };
    // The operand of a parameter of type 0 is node 0, and node 1 has type 1.
    call(&mut p, vec![0]);
    let mut total = 0;
    for _ in 0..31 {
        total = call(&mut p, vec![1; 4096]);
    }
    // One entry is left after the last call.
    let left = LIMIT - total - 2;
    let last = [vec![1; left / 33], vec![0; left % 33]].concat();
    assert_eq!(call(&mut p, last), LIMIT - 1);

    let with = |p: &Proposal, unread: Node| {
        let mut p = p.clone();
        p.nodes.push(unread);
        check(&p)
    };
    let small = node("neg", 0, &[0]);
    let root = with(&p, small.clone()).unwrap().test_root;
    assert!(root.is_some());
    let large = Node {
        r#type: Some(1),
        ..node("neg", 0, &[1])
    };
    let refusal = with(&p, large).unwrap_err();
    assert_eq!(refusal.code, TABLES);
    assert!(refusal.detail.contains("too large together"));

    // A signal takes the last entry, so nothing is left for an unread node.
    let mut tapped = p.clone();
    tapped.nodes.push(small.clone());
    tapped.learning = Some(Learning {
        model: Some(0),
        signals: vec![Signal {
            kind: Some(SignalKind::Tap as i32),
            node: Some(p.nodes.len() as u32),
            port: Some(0),
            r#type: Some(0),
        }],
        ..Default::default()
    });
    assert_eq!(check(&tapped).unwrap().test_root, root);
    assert_eq!(with(&tapped, small).unwrap_err().code, TABLES);
}

#[test]
fn the_registry_holds_the_frozen_inventory() {
    let mut golden: Vec<_> = include_str!("../../../schemas/inventory/golden-v1.txt")
        .lines()
        .filter_map(|line| line.strip_prefix("op ")?.split(' ').next())
        .collect();
    golden.sort_unstable();
    assert_eq!(registry::names().collect::<Vec<_>>(), golden);
    assert_eq!(golden.len(), 40);
    let sum = registry::lookup("reduce_sum", 1).unwrap();
    assert_eq!(sum.rule, "mf-inventory/1 type rule reduce_sum");
    assert_eq!(sum.numerics, mf_air::Numerics::Reduction(0));
    assert!(registry::lookup("reduce_sum", 2).is_none());
    // The meaning digests of the new operations, from a second program.
    for (name, meaning) in MEANINGS {
        let got = registry::lookup(name, 1).unwrap().meaning();
        assert_eq!(got.to_string(), meaning, "{name}");
    }
}
const MEANINGS: [(&str, &str); 8] = [
    (
        "matmul",
        "591d8c8624826ad9a5a35a772d8404218e9de04bd3b772554aac7da90025a650",
    ),
    (
        "reduce_sum",
        "de454e718715bb2f8a148ee919b56731098987a64208abb8af043f0ea2b71bf7",
    ),
    (
        "sqrt",
        "40d1a3752f78d5de15705b11024e898fe777a0a4b318374ca10f639b2701df7b",
    ),
    (
        "broadcast",
        "84a9d6a0c181da6710648903060ea9e1e6b990c5bf0c613dc310fb48a52fb9f0",
    ),
    (
        "stop_gradient",
        "fe9aaa1e8c69924892c5265094541b9a470262e94874b91ddf4a196a645dbe94",
    ),
    (
        "roll",
        "8a94d46ce926cbb08574cdb349e3196888345a09dc6a40962f492d1ef3cd7ddf",
    ),
    (
        "transpose",
        "068a6a93e99628e9407855f3477e9e237c8a7b737d2e1ada76e94ad9cc157111",
    ),
    (
        "reshape",
        "b4299cc59a5be5335a97b1e9a9f9ce8d5d85e486da7bc582e12bd884fd17075e",
    ),
];
