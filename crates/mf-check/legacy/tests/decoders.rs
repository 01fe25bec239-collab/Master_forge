//! Deterministic decoder exercises. Only this isolated library test can
//! select all compiled profiles. No registry is exposed through mf-check.
use forge_decision::{
    Checks, Document, Plan, Registry, continuous, gate, policy,
    wire::{self, Value as V},
};

fn perturb(seed: &mut u64, bytes: &[u8], mut visit: impl FnMut(&[u8])) {
    visit(bytes);
    for end in 0..bytes.len() {
        visit(&bytes[..end]);
    }
    for _ in 0..128 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        let mut b = bytes.to_vec();
        let i = *seed as usize % b.len();
        b[i] ^= 1 << (*seed >> 61);
        visit(&b);
        b.push((*seed >> 32) as u8);
        visit(&b);
    }
}

fn frame(tag: u8, b: &[u8]) -> Vec<u8> {
    [&[tag][..], &(b.len() as u64).to_be_bytes(), b].concat()
}

#[test]
fn seeded_frames_and_canonical_words() {
    let mut seed = 0x0005_4051;
    for name in [
        "tokens",
        "argmax",
        "topk",
        "coupled-replay",
        "rejection-screen",
    ] {
        perturb(&mut seed, name.as_bytes(), |bytes| {
            if let Ok(name) = std::str::from_utf8(bytes)
                && let Some(kind) = Checks::parse(&[name])
            {
                assert_eq!(kind.names(), &[name]);
            }
        });
    }
    let mut corpus = vec![
        V::Null.encode(),
        V::X.encode(),
        V::Bool(true).encode(),
        V::Int((-129).into()).encode(),
        V::Text("α".into()).encode(),
        V::Bytes([0, 255].into()).encode(),
        V::Ratio((3.into(), 7.into()).into()).encode(),
        V::Map([("k".into(), V::Int(1.into()))].into()).encode(),
        std::iter::once(b'y')
            .chain(u64::MAX.to_be_bytes())
            .collect(),
    ];
    let mut deep = V::Null.encode();
    for _ in 0..6 {
        deep = frame(b'l', &deep);
        corpus.push(deep.clone());
    }
    for (name, width) in [
        ("bool", 1),
        ("int8", 1),
        ("uint8", 1),
        ("int16", 2),
        ("uint16", 2),
        ("int32", 4),
        ("uint32", 4),
        ("int64", 8),
        ("uint64", 8),
        ("float16", 2),
        ("bfloat16", 2),
        ("float32", 4),
        ("float64", 8),
    ] {
        let tensor = frame(
            b't',
            &[
                frame(b's', name.as_bytes()),
                frame(b'l', &frame(b'i', &[1])),
                frame(b'y', &vec![0; width]),
            ]
            .concat(),
        );
        assert!(wire::decode(&tensor).is_ok());
        corpus.push(tensor);
    }
    for b in corpus {
        perturb(&mut seed, &b, |input| {
            if let Ok(v) = wire::decode(input) {
                assert_eq!(v.encode(), input);
                assert_eq!(wire::decode(&v.encode()), Ok(v.clone()));
                if let Ok(active) = continuous::validate(&v) {
                    assert!(active.norms().n <= input.len());
                }
            }
        });
    }
}

#[test]
fn seeded_documents_in_every_input_position() {
    let mut seed = 0x51_00_02;
    let decl = V::Map(
        [
            ("dtype".into(), V::Text("int64".into())),
            ("shape".into(), V::List(vec![])),
        ]
        .into(),
    )
    .encode();
    let word = frame(
        b't',
        &[
            frame(b's', b"int64"),
            frame(b'l', &[]),
            frame(b'y', &[0; 8]),
        ]
        .concat(),
    );
    let record = V::Map(Default::default()).encode();
    let documents = [&decl[..], &word, &word, &record];
    for i in 0..documents.len() {
        perturb(&mut seed, documents[i], |sample| {
            let mut args = documents;
            args[i] = sample;
            let [d, r, y, record] = args;
            let (d, r, y) = (Document::new(d), Document::new(r), Document::new(y));
            let checks = [
                Checks::Tokens,
                Checks::Argmax,
                Checks::TopK,
                Checks::Coupled,
                Checks::Screen,
                Checks::Both,
            ];
            for kind in checks {
                let p = Plan::new(kind, &[record], Registry::Production);
                let bound = p.bind(&d, &r);
                let first = bound.evaluate(&y);
                assert_eq!(first.outcomes.len(), kind.names().len());
                assert_eq!(first, bound.evaluate(&y));
                if i != 2 && wire::decode(sample).is_err() {
                    assert!(first.outcomes.iter().all(|x| x.status == "Inconclusive"));
                }
            }
        });
    }
}

#[test]
fn seeded_gate_and_scope_deserialization() {
    let mut seed = 0x51_00_03;
    let doc=br#"{"pi":"p","s":"s","w":"w","o":"a","P":"tokens","A":["exact"],"scope":"exact","reason":"x","status":"Pass","record":["h",[]]}"#;
    let mut parsed = 0;
    perturb(&mut seed, doc, |bytes| {
        if let Ok(k) = serde_json::from_slice::<gate::Key>(bytes) {
            let _ = policy::scope_check(&k.w);
        }
        if let (Ok(r), Ok(q)) = (
            serde_json::from_slice::<gate::Receipt>(bytes),
            serde_json::from_slice::<gate::Request>(bytes),
        ) {
            let outputs = [("a".into(), "discrete".into())];
            let (status, votes) = gate::consume(&[&r], &[q], &outputs);
            assert!(matches!(status, "Pass" | "Fail" | "Unknown"));
            assert_eq!(votes.len(), 1);
            parsed += 1;
        }
    });
    assert!(parsed > 1);
    let workload=br#"{"op":"attention","T":1,"d":1,"C":1,"dtype":"float32","device":"cpu","implementation":"impls.attn_online","population":{"sigma":1,"dist":"normal"}}"#;
    perturb(&mut seed, workload, |bytes| {
        if let Ok(w) = serde_json::from_slice(bytes) {
            let result = policy::scope_check(&w);
            assert_eq!(result, policy::scope_check(&w));
        }
    });
}
