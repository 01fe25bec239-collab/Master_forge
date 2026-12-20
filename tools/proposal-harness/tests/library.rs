use mf_sdk::air::sdk::*;
use proposal_harness::check;
#[test]
fn every_mechanism_is_pinned_and_reopens() {
    let expected = [
        ("empty", "param"),
        ("residual", "add"),
        ("affine", "matmul"),
        ("two_tap", "scan"),
        ("cyclic", "roll"),
        ("leaky", "add"),
        ("diagonal", "mul"),
        ("gated", "exp"),
        ("previous", "scan"),
        ("delta", "matmul"),
        ("linear_attention", "matmul"),
        ("causal_attention", "reduce_max"),
        ("rms", "sqrt"),
        ("channel_mix", "square"),
        ("threshold", "ge"),
        ("squared_error", "square"),
        ("prediction", "stop_gradient"),
    ];
    assert_eq!(library().count(), expected.len());
    for (name, op) in expected {
        let entry = library().find(|e| e.name == name).unwrap();
        assert!(!entry.paper.is_empty() && !entry.contract.is_empty());
        assert_eq!(entry.licence, "MIT OR Apache-2.0");
        let mut b = Builder::default();
        b.mechanism(name, entry.reference, entry.licence);
        let p = b.clone().finish().unwrap();
        let answer = check(&p).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(p.nodes.iter().any(|n| n.operation() == op), "{name}");
        for n in &p.nodes {
            assert!(mf_air::registry::lookup(n.operation(), n.version()).is_some())
        }
        for lang in [Lang::Python, Lang::Rust] {
            let source = regenerate(&b, lang).unwrap();
            assert!(source.text.contains(entry.licence));
            let copy = source.reopen().unwrap();
            assert_eq!(copy.origins(), b.origins());
            assert_eq!(check(&copy.finish().unwrap()).unwrap(), answer);
        }
        let mut bad = Builder::default();
        bad.mechanism(name, [0; 32], entry.licence);
        assert!(bad.finish().is_err());
    }
}
