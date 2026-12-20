//! Digest-only controls. Graphs rebuilt here provide no historical exchange bytes.
use mf_air::*;
use std::collections::HashMap;

fn dk(context: &str, fields: &[&[u8]]) -> [u8; 32] {
    let mut h = blake3::Hasher::new_derive_key(context);
    for f in fields {
        h.update(&(f.len() as u64).to_le_bytes());
        h.update(f);
    }
    *h.finalize().as_bytes()
}
fn t() -> Type {
    Type::f32([Dim::Lit(1)])
}
fn tuple() -> Type {
    Type::f32([Dim::Lit(u32::MAX)])
}
fn word(b: &mut AirBuilder, name: &str, v: u32, args: &[usize]) -> usize {
    b.op(Op::builtin(name, t(), v), args)
}
fn params(b: &mut AirBuilder, n: u32) -> Vec<usize> {
    (0..n).map(|i| word(b, "param", i, &[])).collect()
}
fn custom(b: &mut AirBuilder, x: usize) -> usize {
    let mut op = Op::new(
        Definition {
            external_outputs: Some(1),
            name: "test.payload_observer".into(),
            version: 1,
            rule: "declared signature".into(),
            effect: "pure".into(),
            respects_nan: false,
            reference: dk("w1 worker artifact", &[&17u32.to_le_bytes()]),
            numerics: Numerics::Opaque,
            commutative_operands: vec![],
        },
        t(),
        [0, 0],
    );
    op.external = true;
    b.op(op, &[x])
}
fn call(b: &mut AirBuilder, ty: Type, region: usize, instance: u32, args: &[usize]) -> usize {
    let mut op = Op::builtin("call", ty, 0);
    op.words[1] = instance;
    b.apply(op, &[region], args)
}
fn observe(b: &mut AirBuilder, kind: &str, x: usize) -> usize {
    match kind {
        "obs" | "loopobs" | "scanobs" => custom(b, x),
        "negobs" => {
            let n = word(b, "neg", 0, &[x]);
            custom(b, n)
        }
        "resp" | "resploop" => {
            let z = word(b, "const", 0, &[]);
            word(b, "lt", 0, &[x, z])
        }
        "bitcast" => word(b, "bitcast", 0, &[x]),
        "callobs" | "callresp" | "nestobs" => {
            let p = params(b, 1)[0];
            let y = observe(b, if kind == "callresp" { "resp" } else { "obs" }, p);
            let r = b.region(&[t()], &[y]);
            call(b, t(), r, 5, &[x])
        }
        _ => panic!("{kind}"),
    }
}
fn carried(b: &mut AirBuilder, k: &str, rev: bool, x: usize, y: usize) -> usize {
    let z = word(b, "const", 0, &[]);
    let p = params(b, 5);
    let s = word(b, "add", 0, &if rev { [p[4], p[3]] } else { [p[3], p[4]] });
    let ts = vec![t(); 5];
    let (n, i) = if k == "scanobs" {
        let o = observe(b, k, p[0]);
        let body = b.region(&ts, &[s, o]);
        let xs = b.op(Op::builtin("input", Type::f32([Dim::Lit(2)]), 3), &[]);
        (
            b.apply(Op::builtin("scan", tuple(), 0), &[body], &[z, z, xs, x, y]),
            1,
        )
    } else {
        let o = observe(b, k, p[1]);
        let one = word(b, "const", 1f32.to_bits(), &[]);
        let inc = word(b, "add", 0, &[p[0], one]);
        let body = b.region(&ts, &[inc, s, o, p[3], p[4]]);
        let q = params(b, 5);
        let two = word(b, "const", 2f32.to_bits(), &[]);
        let lt = word(b, "lt", 0, &[q[0], two]);
        let cond = b.region(&ts, &[lt]);
        (
            b.apply(
                Op::builtin("while", tuple(), 0),
                &[cond, body],
                &[z, z, z, x, y],
            ),
            2,
        )
    };
    word(b, "proj", i, &[n])
}

fn case(name: &str) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let root = if name.starts_with("sig_")
        || name.starts_with("arity")
        || matches!(name, "square" | "negative")
        || name.contains("tied")
    {
        let wide = |n| Type::f32([Dim::Var("T".into()), Dim::Lit(n)]);
        let ty = match name {
            "square" | "negative" => t(),
            "sig_d32" => wide(32),
            _ => wide(64),
        };
        if name == "tied_rev" {
            b.op(Op::builtin("weight", ty.clone(), 0), &[]);
            b.op(Op::builtin("input", t(), 9), &[]);
        }
        let x = b.op(Op::builtin("input", ty.clone(), 0), &[]);
        let p = b.op(Op::builtin("param", ty.clone(), 0), &[]);
        if name.contains("tied") {
            let w = b.op(Op::builtin("weight", ty.clone(), 0), &[]);
            let z = b.op(Op::builtin("mul", ty.clone(), 0), &[p, w]);
            let r = b.region(std::slice::from_ref(&ty), &[z]);
            let (i, j) = match name {
                "untied" => (10, 11),
                "untied_relabel" => (11, 12),
                _ => (10, 10),
            };
            let first = call(&mut b, ty.clone(), r, i, &[x]);
            call(&mut b, ty, r, j, &[first])
        } else {
            let mut ts = vec![ty.clone()];
            let mut args = vec![x];
            if name == "arity2" {
                ts.push(wide(32));
                args.push(b.op(Op::builtin("input", wide(32), 1), &[]))
            }
            let z = b.op(
                Op::builtin(
                    if name == "square" { "square" } else { "neg" },
                    ty.clone(),
                    0,
                ),
                &[p],
            );
            let r = b.region(&ts, &[z]);
            call(&mut b, ty, r, 5, &args)
        }
    } else {
        let (k, dir) = name.split_once('_').unwrap();
        let rev = dir == "rev";
        let (x, y) = if dir == "ins_rev" {
            let y = word(&mut b, "input", 2, &[]);
            (word(&mut b, "input", 1, &[]), y)
        } else {
            (word(&mut b, "input", 1, &[]), word(&mut b, "input", 2, &[]))
        };
        if matches!(k, "loopobs" | "scanobs" | "nestobs" | "resploop") {
            carried(&mut b, k, rev, x, y)
        } else {
            let sum = word(
                &mut b,
                if k == "sub" { "sub" } else { "add" },
                0,
                &if rev { [y, x] } else { [x, y] },
            );
            if matches!(k, "sum" | "sub") {
                sum
            } else {
                observe(&mut b, k, sum)
            }
        }
    };
    (b, root)
}

#[test]
fn archived_digests_and_twenty_relations() {
    let mut rows = HashMap::new();
    for line in include_str!("data/ordered-view.txt").lines() {
        let a: Vec<_> = line.split_whitespace().collect();
        let (b, r) = case(a[0]);
        let pair = (b.ordered(r).unwrap(), b.candidate(r).unwrap());
        assert_eq!(pair.0.to_hex(), a[1], "{}", a[0]);
        assert_eq!(pair.1.to_hex(), a[2], "{}", a[0]);
        rows.insert(a[0], pair);
    }
    assert_eq!(rows.len(), 36);
    let mut count = 0;
    for line in include_str!("data/relations.txt").lines() {
        let a: Vec<_> = line.split_whitespace().collect();
        let (x, y) = (rows[a[0]], rows[a[1]]);
        assert_eq!(
            format!("{}{}", u8::from(x.0 == y.0), u8::from(x.1 == y.1)),
            a[2]
        );
        count += 1
    }
    assert_eq!(count, 20);
}
#[test]
fn threshold_and_derivative_changes() {
    for (i, line) in include_str!("data/variants.txt").lines().enumerate() {
        let mut b = AirBuilder::new();
        let p = params(&mut b, 5);
        let dv = word(&mut b, "mul", 0, &[p[3], p[0]]);
        let v = word(&mut b, "add", 0, &[dv, p[1]]);
        let s = if i == 2 {
            word(&mut b, "ge", 0, &[v, p[2]])
        } else {
            word(&mut b, "lt", 0, &[p[2], v])
        };
        let out = word(&mut b, "where", 0, &[s, p[4], v]);
        let region = b.region(&vec![t(); 5], &[out, s]);
        let def = Definition {
            external_outputs: Some(2),
            name: "snn.lif_step".into(),
            version: 1,
            rule: "(f32,f32,f32,f32,f32)->(f32,f32) elementwise".into(),
            effect: "pure".into(),
            respects_nan: true,
            reference: *b.ordered(region).unwrap().as_bytes(),
            numerics: Numerics::Elementwise,
            commutative_operands: vec![],
        };
        let rule = dk(
            "w1 surrogate derivative",
            &[
                b"fast_sigmoid",
                &if i == 3 { 25f32 } else { 10f32 }.to_le_bytes(),
            ],
        );
        let mut op = Op::new(def.clone(), tuple(), [0, 0]);
        op.external = true;
        let mut b = AirBuilder::new();
        let args = [
            ("input", 0),
            ("input", 1),
            ("const", 1f32.to_bits()),
            ("const", 0),
        ]
        .map(|(op, a)| word(&mut b, op, a, &[]));
        let [v, x, one, z] = args;
        let n = b.op(op, &[v, x, one, one, z]);
        b.bind(n, rule).unwrap();
        let outputs = [0, 1].map(|i| word(&mut b, "proj", i, &[n]));
        let root = b.op(Op::builtin("tuple", tuple(), 0), &outputs);
        let mut arena = Arena::default();
        let id = arena.intern(&b, root).unwrap();
        let primal = arena.se_root(id).unwrap();
        let view = arena.nc_view(id).unwrap();
        let ds: Vec<u8> = arena
            .meanings(id, true)
            .unwrap()
            .iter()
            .flat_map(|m| *m.as_bytes())
            .collect();
        let diff = SemDigest::from_bytes(dk(
            "w1 air-se/2 differentiable subject",
            &[primal.as_bytes(), &ds],
        ));
        assert_eq!(
            format!(
                "{} {} {primal} {view} {diff}",
                def.meaning(),
                def.derivative_meaning(rule)
            ),
            line
        );
    }
}
#[test]
fn reject_external_projection_overrun() {
    let mut b = AirBuilder::new();
    let n = word(&mut b, "input", 0, &[]);
    let x = custom(&mut b, n);
    let mut row = b.rows()[x].clone();
    let Kind::Op(op) = &mut row.kind else {
        unreachable!()
    };
    op.ty = tuple();
    let z = b.push(row);
    let y = word(&mut b, "proj", 99, &[z]);
    assert!(b.validate(y).is_err());
}
#[test]
fn tied_perturbs_local_numbering() {
    assert_ne!(case("tied").0, case("tied_rev").0)
}
