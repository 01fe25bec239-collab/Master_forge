use super::*;
use std::collections::BTreeMap;

fn cells() -> impl Iterator<Item = (Design, u16)> {
    // Ten colours, then a row-major bit per directed edge (low bit first),
    // then the independent class number in order of first occurrence.
    let data = include_bytes!("cells.bin");
    assert_eq!(data.len(), 100_000 * 25);
    data.chunks_exact(25).map(|row| {
        let edges = (0..100)
            .filter(|i| row[10 + i / 8] & (1 << (i % 8)) != 0)
            .map(|i| (i / 10, i % 10))
            .collect();
        let colors = row[..10].iter().copied().map(u32::from).collect();
        (
            Design::new(colors, edges).unwrap(),
            u16::from_le_bytes([row[23], row[24]]),
        )
    })
}

#[test]
fn stored_partition() {
    let mut forms = BTreeMap::new();
    let mut classes = BTreeMap::new();
    let mut checked = 0;
    for (i, (g, class)) in cells().enumerate() {
        let Canonical::Decided(bytes) = canonical(&g) else {
            panic!("undecided at {i}")
        };
        assert_eq!(
            *forms.entry(bytes.clone()).or_insert(class),
            class,
            "merge at {i}"
        );
        if let Some((previous, exemplar)) = classes.get(&class) {
            assert_eq!(&bytes, previous, "split at {i}");
            assert!(
                matches!(same(&g, exemplar), Comparison::Mapping(_)),
                "mapping at {i}"
            );
            checked += 1;
        } else {
            classes.insert(class, (bytes, g));
        }
    }
    assert_eq!(
        (forms.len(), classes.len(), checked),
        (49_559, 49_559, 50_441)
    );
}

#[test]
fn rejects_false_witnesses() {
    let a = Design::new(vec![0, 0, 0], vec![(0, 1), (0, 1), (1, 2)]).unwrap();
    assert!(!verify_mapping(&a, &a, &[0, 2, 1]));
    assert!(!verify_mapping(&a, &a, &[0, 0, 2]));
    assert!(!verify_mapping(&a, &a, &[0, 1, 3]));
    assert!(!verify_mapping(&a, &a, &[0, 1]));
    let b = Design::new(vec![0, 0, 0], vec![(0, 1), (1, 2), (1, 2)]).unwrap();
    assert_eq!(same(&a, &b), Comparison::Different);
    assert!(Design::new(vec![1], vec![(0, 1)]).is_err());
    assert!(matches!(compare(&a, &a, 0), Comparison::Undecided(_)));
}

#[test]
fn refinement_alone_does_not_merge_regular_graphs() {
    let mut graphs = cells();
    let a = graphs.next().unwrap().0;
    let b = graphs.nth(1).unwrap().0;
    assert_eq!(same(&a, &b), Comparison::Different);
}

#[test]
fn no_unchecked_merge() {
    let g = Design::new(vec![0, 0], vec![(0, 1)]).unwrap();
    assert_eq!(checked_mapping(&g, &g, vec![1, 0]), Comparison::Different);
    let h = Design::new(vec![0, 1], vec![(0, 1)]).unwrap();
    assert_eq!(checked_mapping(&g, &h, vec![0, 1]), Comparison::Different);
}

#[test]
fn learned_symmetry_bounds_branching() {
    let mut colors = vec![0, 1];
    let mut edges = vec![];
    for i in 0..12 {
        let a = 2 + 3 * i;
        colors.extend([2, 3, 4]);
        edges.extend([(0, a), (a, a + 1), (a + 1, a + 2), (a + 2, 1)]);
    }
    let g = Design::new(colors, edges).unwrap();
    assert!(matches!(same(&g, &g), Comparison::Mapping(_)));
    assert!(matches!(compare(&g, &g, 2), Comparison::Undecided(_)));
}

fn typed(commutes: bool) -> Vec<Node> {
    ["left", "right", "combine"]
        .map(|op| Node {
            operation: op.as_bytes().to_vec(),
            commutative: commutes && op == "combine",
            ..Default::default()
        })
        .to_vec()
}

fn inputs() -> Vec<Connection> {
    (0..2)
        .map(|i| Connection {
            from: i,
            output: 0,
            to: 2,
            input: i as u32,
            role: Role::Operand,
        })
        .collect()
}

#[test]
fn ordered_operands_are_distinct() {
    let mut swapped = inputs();
    swapped[0].input = 1;
    swapped[1].input = 0;
    for commutes in [false, true] {
        let left = Design::encode(&typed(commutes), &inputs()).unwrap();
        let right = Design::encode(&typed(commutes), &swapped).unwrap();
        assert_eq!(canonical(&left) == canonical(&right), commutes);
        assert_eq!(
            matches!(same(&left, &right), Comparison::Mapping(_)),
            commutes
        );
    }
    swapped[0].input = 0;
    assert!(Design::encode(&typed(false), &swapped).is_err());
}

#[test]
fn settings_ports_and_sharing_survive_relabeling() {
    let nodes = typed(false);
    let a = Design::encode(&nodes, &inputs()).unwrap();
    let mut reversed = nodes.clone();
    reversed.swap(0, 1);
    let mut links = inputs();
    links[0].from = 1;
    links[1].from = 0;
    assert!(matches!(
        same(&a, &Design::encode(&reversed, &links).unwrap()),
        Comparison::Mapping(_)
    ));
    for change in 0..8 {
        let mut edited = nodes.clone();
        let n = &mut edited[1];
        match change {
            0 => n.shape.push(3),
            1 => n.dtype.push(1),
            2 => n.numeric.push(2),
            3 => n.code.push(3),
            4 => n.abi.push(4),
            5 => n.effects.push(5),
            6 => n.rng.push(6),
            _ => n.operation.push(0),
        }
        assert_eq!(
            same(&a, &Design::encode(&edited, &inputs()).unwrap()),
            Comparison::Different
        );
    }
    let mut changed = inputs();
    changed[1].output = 1;
    assert_eq!(
        same(&a, &Design::encode(&nodes, &changed).unwrap()),
        Comparison::Different
    );
    for role in [Role::Alias, Role::Parameter] {
        let mut equal = nodes.clone();
        equal[1] = equal[0].clone();
        let mut links = inputs();
        for link in &mut links {
            link.role = role.clone();
        }
        let independent = Design::encode(&equal, &links).unwrap();
        links[1].from = 0;
        assert_eq!(
            same(&independent, &Design::encode(&equal, &links).unwrap()),
            Comparison::Different
        );
    }
}

#[test]
fn state_cycles_keep_initialization_and_delay() {
    let make = |delay, byte| {
        let mut links = inputs();
        links[0].from = 2;
        links[0].role = Role::State {
            delay,
            initial: vec![byte],
        };
        Design::encode(&typed(true), &links).unwrap()
    };
    assert_eq!(same(&make(1, 0), &make(2, 0)), Comparison::Different);
    assert_eq!(same(&make(1, 0), &make(1, 1)), Comparison::Different);
}

#[test]
fn every_renumbering() {
    let cases = oracle::cases();
    assert_eq!(cases.len(), 60_000);
    let mut forward = BTreeMap::new();
    let mut reverse = BTreeMap::new();
    let keys: Vec<_> = std::thread::scope(|scope| {
        let tasks: Vec<_> = cases
            .chunks_exact(15_000)
            .map(|chunk| scope.spawn(move || chunk.iter().map(oracle::minimum).collect::<Vec<_>>()))
            .collect();
        tasks.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(keys.len(), cases.len());
    for (i, (case, key)) in cases.iter().zip(keys).enumerate() {
        assert_eq!(
            oracle::minimum(case),
            key,
            "serial and parallel reference at {i}"
        );
        let graph = Design::new(case.colors.clone(), case.edges.clone()).unwrap();
        let Canonical::Decided(bytes) = canonical(&graph) else {
            panic!("undecided graph {i}")
        };
        assert_eq!(
            *forward.entry(bytes.clone()).or_insert(key),
            key,
            "merge at {i}"
        );
        assert_eq!(
            *reverse.entry(key).or_insert_with(|| bytes.clone()),
            bytes,
            "split at {i}"
        );
    }
    assert_eq!((forward.len(), reverse.len()), (26_412, 26_412));
}

#[test]
fn comparison_runs_the_independent_check() {
    let a = Design::new(vec![0, 1, 2], vec![(0, 1), (0, 1), (1, 2)]).unwrap();
    let b = Design::new(vec![2, 0, 1], vec![(1, 2), (2, 0), (1, 2)]).unwrap();
    let before = MAPPING_CHECKS.get();
    assert_eq!(same(&a, &b), Comparison::Mapping(vec![1, 2, 0]));
    assert!(
        MAPPING_CHECKS.get() > before,
        "mapping returned without verification"
    );
}

#[test]
fn endpoints_exclude_synthetic_ports() {
    let nodes = typed(false);
    let mut links = inputs();
    links[0].from = nodes.len();
    assert!(Design::encode(&nodes, &links).is_err());
    links[0].from = 0;
    links[0].to = nodes.len();
    links[0].role = Role::Alias;
    assert!(Design::encode(&nodes, &links).is_err());
}
