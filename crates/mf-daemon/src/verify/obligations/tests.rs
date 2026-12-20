use super::*;

fn width5(width: u32) -> Node {
    let token = |id: &str, w| Node::new(id, Kind::Token, w, w, vec![]);
    let a = Node::new(
        "a",
        Kind::Compose,
        4,
        width,
        vec![token("x", 4), token("y", width)],
    );
    Node::new("r", Kind::Compose, 4, 4, vec![a, token("z", 4)])
}

#[test]
fn both_edges_and_all_ten_claims() {
    let g = generate(&width5(5)).unwrap();
    let expected = [
        ("x/shape", Route::Finite, vec![]),
        ("y/shape", Route::Finite, vec![]),
        ("z/shape", Route::Finite, vec![]),
        ("x.out/causality", Route::Kernel, vec!["x/shape"]),
        ("y.out/causality", Route::Kernel, vec!["y/shape"]),
        ("z.out/causality", Route::Kernel, vec!["z/shape"]),
        ("a/edge_width", Route::Finite, vec!["x/shape", "y/shape"]),
        (
            "r/edge_width",
            Route::Finite,
            vec!["a/edge_width", "z/shape"],
        ),
        (
            "a.out/flow_class_compose",
            Route::Kernel,
            vec!["a/edge_width", "x.out/causality", "y.out/causality"],
        ),
        (
            "r.out/flow_class_compose",
            Route::Kernel,
            vec![
                "r/edge_width",
                "a.out/flow_class_compose",
                "z.out/causality",
            ],
        ),
    ];
    assert_eq!(g.checks.len(), expected.len());
    for (id, route, deps) in expected {
        let check = &g.checks[id];
        assert_eq!(check.route, route);
        assert_eq!(check.deps, deps);
    }
    assert_eq!(g.checks["a/edge_width"].edge, Some((4, 5)));
    assert_eq!(g.checks["r/edge_width"].edge, Some((5, 4)));
}
