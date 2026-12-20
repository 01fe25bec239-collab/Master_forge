mod helpers {
    include!("../../../tests/topk/helpers.rs");
}

use super::topk_index;
use helpers::{field, first_infeasible, frame, wire_tensor};

fn candidates(prefix: &mut Vec<u8>, lists: &mut Vec<Vec<u8>>) {
    if !prefix.is_empty() {
        lists.push(prefix.clone());
    }
    if prefix.len() < 4 {
        for id in 0..5 {
            if !prefix.contains(&id) {
                prefix.push(id);
                candidates(prefix, lists);
                prefix.pop();
            }
        }
    }
}

fn check_lists(lists: &[Vec<u8>], scores: [u8; 5], radii: [u8; 5]) {
    for ordered in [false, true] {
        let record = frame(
            b'm',
            &[
                field("allow", wire_tensor("uint8", &[5], &radii)),
                field("ordered", frame(b'b', &[u8::from(ordered)])),
                field("ref_logits", wire_tensor("uint8", &[1, 5], &scores)),
            ]
            .concat(),
        );
        for ids in lists {
            let indices: Vec<_> = ids.iter().copied().map(usize::from).collect();
            assert_eq!(
                topk_index(&[&record], 0, &indices),
                first_infeasible(ids, ordered, &scores, &radii),
                "ids={ids:?} ordered={ordered} scores={scores:?} radii={radii:?}"
            );
        }
    }
}

#[test]
fn exhaustive_topk_witness_matches_pairwise_constraints() {
    let mut lists = Vec::new();
    candidates(&mut Vec::new(), &mut lists);
    assert_eq!(lists.len(), 5 + 20 + 60 + 120);

    assert!(lists.windows(2).all(|pair| pair[0] < pair[1]));

    // Check the production locator directly, including feasible rows. Split the
    // 6^5 assignments across four workers to bound the debug test runtime.
    let lists = &lists;
    std::thread::scope(|scope| {
        for start in 0..4 {
            scope.spawn(move || {
                for code in (start..6_usize.pow(5)).step_by(4) {
                    check_assignment(lists, code);
                }
            });
        }
    });

    // With no outsider the last selected ID must establish the first floor.
    check_lists(&[vec![0, 1, 2, 4, 3]], [0; 5], [0; 5]);
}

fn check_assignment(lists: &[Vec<u8>], mut code: usize) {
    // Each digit picks a uint8 (score, radius) pair independently.
    let pairs: [u8; 5] = std::array::from_fn(|_| {
        let digit = code % 6;
        code /= 6;
        digit as u8
    });
    let scores = pairs.map(|d| d / 2);
    let radii = pairs.map(|d| d % 2);
    check_lists(lists, scores, radii);
}
