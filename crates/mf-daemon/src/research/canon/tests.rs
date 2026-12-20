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
