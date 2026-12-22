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

// Independent ordered equations from the public contracts. Parameters name
// region positions. Settings on projections and axis operations are explicit.
#[test]
fn ordered_library_equations() {
    for (name, expected) in [
        ("empty", "p0"),
        ("residual", "add(p0,p1)"),
        ("affine", "matmul(p0,p1,p2)"),
        (
            "two_tap",
            "proj0(scan[p1,div(add(mul(3,p1),p0),4)](0,p0)),proj1(scan[p1,div(add(mul(3,p1),p0),4)](0,p0))",
        ),
        (
            "previous",
            "proj0(scan[p1,p0](0,p0)),proj1(scan[p1,p0](0,p0))",
        ),
        (
            "cyclic",
            "add(add(div(p0,2),div(p1,4)),div(mul(p1,roll256(p0)),8))",
        ),
        ("leaky", "div(add(p0,p1),2)"),
        ("diagonal", "add(mul(p2,p0),mul(p3,p1))"),
        (
            "gated",
            "add(p0,mul(div(1,add(1,exp(neg(p2)))),sub(p1,p0)))",
        ),
        (
            "delta",
            "add(p0,matmul(mul(broadcast3(p3),sub(p2,matmul(p0,p1,0))),transpose1(p1),0))",
        ),
        (
            "linear_attention",
            "add(p0,matmul(p2,transpose1(p3),0)),add(p1,p2),div(matmul(transpose1(p4),add(p0,matmul(p2,transpose1(p3),0)),0),broadcast131072(matmul(transpose1(p4),add(p1,p2),0)))",
        ),
        (
            "causal_attention",
            "matmul(div(exp(sub(div(matmul(p0,transpose1(p1),0),2),broadcast3(reduce_max3(div(matmul(p0,transpose1(p1),0),2))))),broadcast3(reduce_sum3(exp(sub(div(matmul(p0,transpose1(p1),0),2),broadcast3(reduce_max3(div(matmul(p0,transpose1(p1),0),2))))),0))),p2,0)",
        ),
        (
            "rms",
            "div(p0,broadcast1(sqrt(div(reduce_sum1(square(p0),0),4))))",
        ),
        (
            "channel_mix",
            "matmul(p2,square(mul(ge(matmul(p1,p0,0),0),matmul(p1,p0,0))),0)",
        ),
        ("threshold", "ge(p0,p1)"),
        ("squared_error", "square(sub(p0,p1))"),
        (
            "prediction",
            "div(reduce_sum1(square(sub(p0,stop_gradient(p1))),0),4)",
        ),
    ] {
        let mut b = Builder::default();
        let entry = library().find(|e| e.name == name).unwrap();
        b.mechanism(name, entry.reference, entry.licence);
        let p = b.finish().unwrap();
        let mut expressions = Vec::<String>::new();
        let ports = |expressions: &[String], ids: &[u32]| {
            ids.iter()
                .map(|&i| expressions[i as usize].as_str())
                .collect::<Vec<_>>()
                .join(",")
        };
        for n in &p.nodes {
            let word = n.setting();
            let text = match n.operation() {
                "param" => format!("p{word}"),
                "const" => f32::from_bits(word.try_into().unwrap()).to_string(),
                op => {
                    let mut tag = op.to_owned();
                    if word != 0 || op == "proj" {
                        tag.push_str(&word.to_string());
                    }
                    for &r in &n.regions {
                        tag.push_str(&format!(
                            "[{}]",
                            ports(&expressions, &p.regions[r as usize].results)
                        ));
                    }
                    format!("{tag}({})", ports(&expressions, &n.operands))
                }
            };
            expressions.push(text);
        }
        assert_eq!(
            ports(&expressions, &p.regions[p.root() as usize].results),
            expected,
            "{name}"
        );
    }
}

// The receiver has only the frame. The builder that made it is gone.
#[test]
fn licences_and_references_reach_the_receiver() {
    use mf_wire::{Codec, DESIGNS, MAX_BYTES, MAX_DEPTH, Message};
    use proposal_harness::ORIGIN;
    let add = |b: &mut Builder, name: &str| {
        let e = library().find(|e| e.name == name).unwrap();
        (b.mechanism(name, e.reference, e.licence), e)
    };
    let send = |mut b: Builder| {
        let mut bytes = vec![];
        b.submit(&mut bytes).unwrap();
        drop(b);
        let codec = Codec::new(MAX_BYTES, MAX_DEPTH, &[DESIGNS]).unwrap();
        match codec.receive(&mut &bytes[..]).unwrap().unwrap().body {
            Message::Proposal(p) => p,
            other => panic!("{other:?}"),
        }
    };
    let derived = |scratch: bool| {
        let mut b = Builder::default();
        if scratch {
            add(&mut b, "rms");
        }
        let (cell, entry) = add(&mut b, "leaky");
        let (again, second) = add(&mut b, "leaky");
        assert_eq!(entry, second);
        let four = b.literal(4);
        let v = b.tensor(ElementType::F32, None, &[four]);
        let (h, x) = (b.param(v, 0), b.param(v, 1));
        let y = b.call(v, cell, 0, &[h, x]);
        let y = b.call(v, again, 0, &[y, x]);
        let y = b.op("neg", v, 0, &[y]);
        b.region(&[v, v], &[y]);
        for lang in [Lang::Python, Lang::Rust] {
            let copy = regenerate(&b, lang).unwrap().reopen().unwrap();
            assert_eq!(copy.finish(), b.clone().finish());
        }
        (b, entry)
    };
    // A mechanism that nothing calls does not leave the draft.
    let mut bytes = vec![];
    assert_eq!(
        derived(true).0.submit(&mut bytes).unwrap_err(),
        "node 0 is never read; use it or remove it"
    );
    assert!(bytes.is_empty());
    let (b, entry) = derived(false);
    let received = send(b);
    let [origin] = &received.origins[..] else {
        panic!("{:?}", received.origins)
    };
    assert_eq!(
        (origin.name(), origin.version(), origin.licence()),
        ("leaky", 1, entry.licence)
    );
    assert_eq!(origin.reference(), entry.reference);

    // Provenance stays outside the design's identity.
    let answer = check(&received).unwrap();
    assert!(answer.test_root.is_some());
    let mut bare = received.clone();
    bare.origins.clear();
    assert_eq!(check(&bare).unwrap(), answer);

    let forged: [fn(&mut mf_wire::record::LibraryOrigin); 4] = [
        |o| o.name = Some("rms".into()),
        |o| o.version = Some(2),
        |o| o.licence = Some("unknown".into()),
        |o| o.reference = Some(vec![0; 32]),
    ];
    for change in forged {
        let mut p = received.clone();
        change(&mut p.origins[0]);
        assert_eq!(check(&p).unwrap_err().code, ORIGIN);
    }
}
