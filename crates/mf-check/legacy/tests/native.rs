use forge_decision::{Checks, Document, Plan, Registry};

// Scalar int64 at 2^53. The next integer would compare equal after an f64 cast.
#[test]
fn warm_plans_preserve_native_words_and_snapshot_identity() {
    let declaration = hex::decode(concat!(
        "6d00000000000000337300000000000000056474797065",
        "730000000000000005696e74363473000000000000000573686170656c0000000000000000"
    ))
    .unwrap();
    let reference = hex::decode(concat!(
        "740000000000000028730000000000000005696e7436346c0000000000000000",
        "7900000000000000080000000000002000"
    ))
    .unwrap();
    let mut next = reference.clone();
    next[reference.len() - 8] = 1;
    let cases = [
        (
            &reference[..],
            "Pass",
            "T3",
            "a70428d6d30a6ca1bec8ca99264f985a7d4277389e17b5a24e1333f5db15ff8a",
        ),
        (
            &next[..],
            "Fail",
            "T4",
            "2a7c8429be50dfb08a2eedadf12978151599ed5c23257b70f940850bcb6a172c",
        ),
        (
            &reference[..reference.len() - 1],
            "Fail",
            "n",
            "2599f2a0f7fc42663afea9b4246c10f4a2bfbf7515c724448ea908e45e9eb5d1",
        ),
    ];
    let d = Document::new(&declaration);
    let r = Document::new(&reference);
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let plan = Plan::new(Checks::Tokens, &[], Registry::Production);
        let bound = plan.bind(&d, &r);
        for i in order.into_iter().cycle().take(9) {
            let (bytes, status, branch, hash) = cases[i];
            let got = bound.evaluate(&Document::new(bytes));
            assert_eq!(got.outcomes.len(), 1);
            assert_eq!(got.outcomes[0].status, status);
            assert_eq!(got.outcomes[0].branch, branch);
            assert_eq!(hex::encode(got.shared), hash);
            assert_eq!(
                got.own[0].1,
                "0ca200fe3398c132a04ccae55bb51ae9ae5a7aabc88176962a77f16705f4f5ac"
            );
        }
    }
}
