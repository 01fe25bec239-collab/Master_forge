use mf_reference::{Element::*, Error, Node, Number, Program, Tensor, Type, inventory, reference};
use std::collections::BTreeMap;

const CASES: &str = include_str!("../../../schemas/inventory/golden-v1.txt");

fn ty(s: &str) -> Type {
    if s == "tuple" {
        return Type::Tuple;
    }
    let (e, dims) = s.strip_suffix(']').unwrap().split_once('[').unwrap();
    let e = match e {
        "bool" => Bool,
        "f64" => F64,
        "f32" => F32,
        "bf16" => Bf16,
        "f16" => F16,
        "f8e4m3" => F8e4m3,
        "f8e5m2" => F8e5m2,
        "u8" => U8,
        "u16" => U16,
        "u32" => U32,
        "u64" => U64,
        "i8" => I8,
        "i16" => I16,
        "i32" => I32,
        "i64" => I64,
        _ => panic!("{e}"),
    };
    Type::Array(
        e,
        dims.split_terminator(',')
            .map(|x| x.parse().unwrap())
            .collect(),
    )
}
fn tensor(parts: &[&str]) -> Tensor {
    let values = parts[1..]
        .iter()
        .map(|s| {
            if parts[0].starts_with('f') || parts[0].starts_with("bf") {
                Number::Float(f64::from_bits(u64::from_str_radix(s, 16).unwrap()))
            } else {
                Number::Int(s.parse().unwrap())
            }
        })
        .collect::<Vec<_>>();
    Tensor {
        ty: ty(parts[0]),
        data: values.into(),
    }
}
fn names(s: &str) -> Vec<String> {
    s.split(',').map(String::from).collect()
}

#[test]
fn inventory_and_named_refusals() {
    let expected: BTreeMap<_, _> = CASES
        .lines()
        .filter_map(|s| s.strip_prefix("op "))
        .map(|s| {
            let (n, v) = s.split_once(' ').unwrap();
            (n, v == "yes")
        })
        .collect();
    let actual: BTreeMap<_, _> = inventory().iter().map(|(n, v)| (*n, v.supported)).collect();
    assert_eq!(expected.len(), 40);
    assert_eq!(actual, expected);
    for name in expected
        .keys()
        .filter(|n| !expected[*n])
        .copied()
        .chain(["unknown"])
    {
        let mut p = Program::default();
        let r = p.regions.entry("main".into()).or_default();
        r.nodes.push(Node::new(name, 0));
        assert_eq!(
            reference(&p, &[]).unwrap_err(),
            Error::Unsupported(name.into())
        );
        if expected.contains_key(name) {
            p.regions.get_mut("main").unwrap().nodes[0].word = 1;
            assert_eq!(reference(&p, &[]).unwrap_err(), Error::SettingInvalid);
        }
    }
}

fn read(case: &str) -> (Program, Vec<Tensor>, Vec<Tensor>, Option<String>) {
    let mut lines = case.lines();
    let header = lines.next().unwrap().split_whitespace().collect::<Vec<_>>();
    let (mut inputs, mut outputs, mut error) = (vec![], vec![], None);
    let mut program = Program::default();
    let mut region = String::new();
    for line in lines {
        let p: Vec<_> = line.split_whitespace().collect();
        match p[0] {
            "in" => inputs.push(tensor(&p[1..])),
            "out" => outputs.push(tensor(&p[1..])),
            "err" => error = Some(p[1].to_string()),
            "region" => region = p[1].into(),
            "return" => {
                program.regions.get_mut(&region).unwrap().returns =
                    p[1..].iter().map(|x| x.to_string()).collect()
            }
            "node" => {
                let mut node = Node::new(p[2], p[3].parse().unwrap());
                node.results = names(p[1]);
                let arrow = p.iter().position(|s| *s == "->").unwrap();
                node.args = p[4..arrow].iter().map(|x| x.to_string()).collect();
                for &s in &p[arrow + 1..] {
                    if let Some(name) = s.strip_prefix('@') {
                        node.regions.push(name.into())
                    } else if let Some(n) = s.strip_prefix("bound=") {
                        node.bound = Some(n.parse().unwrap())
                    } else if let Some(a) = s.strip_prefix("axes=") {
                        node.axes = Some(a.split(',').map(|x| x.parse().unwrap()).collect())
                    } else if s == "reverse" {
                        node.reverse = true
                    } else {
                        node.types.push(ty(s))
                    }
                }
                program
                    .regions
                    .entry(region.clone())
                    .or_default()
                    .nodes
                    .push(node)
            }
            "end" => break,
            _ => panic!("{line}"),
        }
    }
    if program.regions.is_empty() {
        let main = program.regions.entry("main".into()).or_default();
        let mut node = Node::new(header[0], header[3].parse().unwrap());
        for (i, t) in inputs.iter().enumerate() {
            let mut input = Node::new("input", i as u32);
            input.types.push(t.ty.clone());
            let name = format!("x{i}");
            input.results.push(name.clone());
            node.args.push(name);
            main.nodes.push(input);
        }
        for (i, t) in outputs.iter().enumerate() {
            node.types.push(t.ty.clone());
            node.results.push(format!("y{i}"));
        }
        if outputs.is_empty() && !inputs.is_empty() {
            node.types.push(inputs[0].ty.clone());
            node.results.push("y".into());
        }
        main.returns = node.results.clone();
        main.nodes.push(node)
    }
    (program, inputs, outputs, error)
}

fn run(case: &str) {
    let (program, inputs, outputs, error) = read(case);
    let result = reference(&program, &inputs);
    if let Some(err) = error {
        let actual = result.unwrap_err();
        assert_eq!(actual.kind(), err);
    } else {
        let actual = result.unwrap().outputs;
        assert_eq!(actual.len(), outputs.len());
        for (a, b) in actual.iter().zip(outputs) {
            assert_eq!(a.ty, b.ty);
            assert_eq!(a.data.len(), b.data.len());
            for (x, y) in a.data.iter().zip(b.data.iter()) {
                match (x, y) {
                    (Number::Float(x), Number::Float(y)) if y.is_nan() => assert!(x.is_nan()),
                    (Number::Float(x), Number::Float(y)) => assert_eq!(x.to_bits(), y.to_bits()),
                    _ => assert_eq!(x, y),
                }
            }
        }
    }
}

#[test]
fn frozen_cases() {
    let mut count = 0;
    for case in CASES.split("\ncase ").skip(1) {
        eprintln!("{}", case.lines().next().unwrap());
        run(case);
        count += 1;
    }
    assert_eq!(count, 430);
}

#[test]
fn narrow_sources_and_wide_intermediates() {
    for kind in [F16, Bf16, F32] {
        let t = Type::Array(kind, vec![]);
        let mut p = Program::default();
        let main = p.regions.entry("main".into()).or_default();
        for (i, name) in ["x", "y"].into_iter().enumerate() {
            let mut read = Node::new("input", i as u32);
            read.results.push(name.into());
            read.types.push(t.clone());
            main.nodes.push(read);
        }
        let mut plus = Node::new("add", 0);
        plus.args = names("x,y");
        plus.results = names("z");
        plus.types.push(t.clone());
        main.nodes.push(plus);
        main.returns = names("z");
        let scalar = |x| Tensor {
            ty: t.clone(),
            data: [Number::Float(x)].into(),
        };
        assert_eq!(
            reference(&p, &[scalar(1. + f64::EPSILON), scalar(0.)]).unwrap_err(),
            Error::NotExact
        );
        let large = if kind == F16 { 2048. } else { 16777216. };
        assert_eq!(
            reference(&p, &[scalar(large), scalar(1.)]).unwrap().outputs[0].data[0],
            Number::Float(large + 1.)
        );
    }
}

#[test]
fn while_requires_boolean_scalar() {
    for ty in ["f32[]", "bool[1]"] {
        run(&format!(
            "while test word 0
region test
node no const 0 -> {ty}
return no
region main
node zero const 0 -> i32[]
node result while 0 zero -> i32[] @test @body bound=0
return result
err ShapeMismatch"
        ));
    }
}

#[test]
fn predicate_cannot_write_state_through_call() {
    run("while test word 0
in i32[] 0
region write
node old param 0 -> i32[]
node one const 1 -> i32[]
node state state_out 0 old one -> i32[]
node no const 0 -> bool[]
return no
region test
node old param 0 -> i32[]
node no call 0 old -> bool[] @write
return no
region main
node old state_in 0 -> i32[]
node result while 0 old -> i32[] @test @body bound=0
return result
err InvalidProgram");
}

#[test]
fn scan_preserves_carry_shape() {
    run("scan test word 0
in f64[] 0000000000000000
in f64[1,1] 3ff0000000000000
region body
node x param 1 -> f64[1]
return x x
region main
node start input 0 -> f64[]
node xs input 1 -> f64[1,1]
node c,ys scan 0 start xs -> f64[1] f64[1,1] @body
return c ys
err ShapeMismatch");
}

#[test]
fn while_preserves_nested_carry_type() {
    run("while test word 0
in f64[] 0000000000000000
region test
node carry param 0 -> tuple
node b proj 0 carry -> bool[]
return b
region body
node no const 0 -> bool[]
node x const 0 -> f32[]
node pair tuple 0 x x -> tuple
node next tuple 0 no pair -> tuple
return next
region main
node x input 0 -> f64[]
node yes const 1 -> bool[]
node pair tuple 0 x x -> tuple
node initial tuple 0 yes pair -> tuple
node c while 0 initial -> tuple @test @body bound=1
return c
err ShapeMismatch");
}

#[test]
fn external_state_requires_exact_widening() {
    for kind in ["f16", "bf16", "f32"] {
        run(&format!(
            "state_in test word 0
in {kind}[] 3ff0000000000001
region main
node s state_in 0 -> {kind}[]
return s
err NotExact"
        ));
    }
}

#[test]
fn invalid_settings_precede_unsupported_types() {
    for (node, fault) in [
        ("const 256 -> f8e4m3[]", "SettingInvalid"),
        ("transpose 256 x -> f8e4m3[1]", "SettingInvalid"),
        ("broadcast 2 x -> f8e4m3[1]", "SettingInvalid"),
        ("broadcast 65537 x -> f8e5m2[1]", "SettingInvalid"),
        ("reduce_max 1 x -> f8e5m2[] axes=0,0", "AxisRepeated"),
        ("reduce_max 2 x -> f8e5m2[]", "AxisMissing"),
        ("roll 1 x -> f8e5m2[1]", "AxisMissing"),
        ("const 255 -> f8e4m3[]", "Unsupported"),
    ] {
        run(&format!(
            "settings test word 0
region main
node x const 0 -> f32[1]
node y {node}
return y
err {fault}"
        ));
    }
}

#[test]
fn boolean_arithmetic_is_a_type_error() {
    for node in [
        "neg 0 b -> bool[]",
        "square 0 b -> bool[]",
        "matmul 0 m m m -> bool[1,1]",
        "reduce_max 1 v -> bool[]",
        "reduce_sum 1 v b -> bool[]",
    ] {
        run(&format!(
            "bool test word 0
region main
node b const 0 -> bool[]
node v const 0 -> bool[1]
node m const 0 -> bool[1,1]
node y {node}
return y
err ShapeMismatch"
        ));
    }
}

/// The registry has the same list. An integer sum has no declared overflow.
#[test]
fn conversions_and_rounded_sums_have_a_domain() {
    let refuse = |node: &str| {
        run(&format!(
            "domain test word 0
region main
{node}
return y
err ShapeMismatch"
        ))
    };
    let integers = ["u8", "u16", "u32", "i8", "i16", "i32"];
    for e in integers.into_iter().chain(["bool", "f16", "bf16", "f32"]) {
        for (x, y) in [(e, "bool"), ("bool", e)] {
            refuse(&format!(
                "node x const 1 -> {x}[2]
node y convert 0 x -> {y}[2]"
            ));
        }
    }
    for e in integers {
        refuse(&format!(
            "node m const 1 -> {e}[2,2]
node y matmul 0 m m m -> {e}[2,2]"
        ));
        refuse(&format!(
            "node x const 1 -> {e}[2]
node s const 0 -> {e}[]
node y reduce_sum 1 x s -> {e}[]"
        ));
    }
    for e in ["u64", "i64", "f64"] {
        run(&format!(
            "domain test word 0
in {e}[1] {}
region main
node x input 0 -> {e}[1]
node y convert 0 x -> bool[1]
return y
err ShapeMismatch",
            if e == "f64" { "3ff0000000000000" } else { "1" }
        ));
    }
    for e in integers.into_iter().chain(["bool"]) {
        refuse(&format!(
            "node x const 1 -> {e}[2]
node y reduce_max 1 x -> {e}[]"
        ));
    }
    for e in ["u64", "i64"] {
        run(&format!(
            "domain test word 0
in {e}[2] 1 2
region main
node x input 0 -> {e}[2]
node y reduce_max 1 x -> {e}[]
return y
err ShapeMismatch"
        ));
    }
    // This would leave u8. It is refused before any value is added.
    refuse(
        "node x const 255 -> u8[2]
node s const 0 -> u8[]
node y reduce_sum 1 x s -> u8[]",
    );
}

#[test]
fn a_boolean_has_no_order() {
    let mut admitted = vec![];
    for name in ["lt", "ge"] {
        for y in ["bool", "f16", "bf16", "f32", "f64"] {
            let mut p = Program::default();
            let main = p.regions.entry("main".into()).or_default();
            let mut x = Node::new("const", 1);
            x.results = names("x");
            x.types.push(ty("bool[2]"));
            let mut n = Node::new(name, 0);
            n.args = names("x,x");
            n.results = names("y");
            n.types.push(ty(&format!("{y}[2]")));
            main.nodes = vec![x, n];
            main.returns = names("y");
            if reference(&p, &[]).err() != Some(Error::ShapeMismatch) {
                admitted.push(format!("{name} -> {y}"))
            }
        }
    }
    assert!(admitted.is_empty(), "{admitted:?}");
}

/// The three programs run one region zero times. `{y}` is a line of it.
fn unrun(place: &str, body: &str, results: &str) -> String {
    match place {
        "scan" => format!(
            "in f64[] 3ff0000000000000
in f64[0]
region body
node c param 0 -> f64[]
node x param 1 -> f64[]
{body}
return {results}
region main
node c input 0 -> f64[]
node xs input 1 -> f64[0]
node d,ys scan 0 c xs -> f64[] f64[0] @body
return d ys"
        ),
        "while" => format!(
            "in f64[] 3ff0000000000000
region test
node no const 0 -> bool[]
return no
region body
node c param 0 -> f64[]
node x param 0 -> f64[]
{body}
return {results}
region main
node c input 0 -> f64[]
node d while 0 c -> f64[] @test @body bound=0
return d"
        ),
        _ => {
            // The other branch is the chosen one.
            let (word, order) = if place == "then" {
                (0, "@body @plain")
            } else {
                (1, "@plain @body")
            };
            format!(
                "in f64[] 3ff0000000000000
region plain
node c param 0 -> f64[]
return c
region body
node c param 0 -> f64[]
node x param 0 -> f64[]
{body}
return {results}
region main
node c input 0 -> f64[]
node b const {word} -> bool[]
node d cond 0 b c -> f64[] {order}
return d"
            )
        }
    }
}
const PLACES: [&str; 4] = ["scan", "while", "then", "else"];

fn outcome(program: &str) -> Result<(), Error> {
    let (p, inputs, ..) = read(&format!("unrun test word 0\n{program}\nend"));
    reference(&p, &inputs).map(drop)
}

/// The registry refuses the same programs. Types do not depend on the values,
/// so a region is checked even if it never runs.
#[test]
fn a_region_that_never_runs_has_the_declared_types() {
    let mut wrong = vec![];
    for place in PLACES {
        let (result, twice) = if place == "scan" {
            ("c y", "c y y")
        } else {
            ("y", "y y")
        };
        let mut check = |body: &str, results: &str, expected: Result<(), Error>| {
            let actual = outcome(&unrun(place, body, results));
            if actual != expected {
                wrong.push(format!(
                    "{place}: {body} | {results}: {actual:?}, not {expected:?}"
                ))
            }
        };
        check("node y add 0 c x -> f64[]", result, Ok(()));
        // Only a run knows these values.
        check(
            "node y add 0 c x -> f64[]
node i const 127 -> i8[]
node j add 0 i i -> i8[]",
            result,
            Ok(()),
        );
        for (body, results, fault) in [
            ("node y lt 0 c x -> bool[]", result, Error::ShapeMismatch),
            (
                "node y broadcast 1 c -> f64[1]",
                result,
                Error::ShapeMismatch,
            ),
            ("node y tuple 0 c x -> tuple", result, Error::ShapeMismatch),
            ("node y add 0 c x -> f64[]", twice, Error::ShapeMismatch),
            ("node y add 0 c x -> f32[]", result, Error::ShapeMismatch),
            ("node y param 9 -> f64[]", result, Error::SettingInvalid),
            ("node y add 1 c x -> f64[]", result, Error::SettingInvalid),
            ("node y add 0 c z -> f64[]", result, Error::InvalidProgram),
            (
                "node y rng_bits 0 c -> f64[]",
                result,
                Error::Unsupported("rng_bits".into()),
            ),
            // A fault beside the result, and one level further down.
            (
                "node y add 0 c x -> f64[]
node z neg 0 c -> f64[1]",
                result,
                Error::ShapeMismatch,
            ),
            (
                "node b const 1 -> bool[]
node y cond 0 b c -> f64[] @near @deep
return y
region near
node c param 0 -> f64[]
return c
region deep
node c param 0 -> f64[]
node y sqrt 0 c -> f64[1]
return y
region body",
                result,
                Error::ShapeMismatch,
            ),
        ] {
            check(body, results, Err(fault));
        }
    }
    // The carry of the scan has its own port.
    let scan = |body, results| outcome(&unrun("scan", body, results));
    let narrow = "node y const 0 -> f32[]";
    if scan(narrow, "y x") != Err(Error::ShapeMismatch) {
        wrong.push("scan carry".into())
    }
    // A nested carry is compared part by part.
    for (part, good) in [("p", true), ("n", false)] {
        let actual = outcome(&format!(
            "in f64[] 3ff0000000000000
region test
node no const 0 -> bool[]
return no
region body
node p param 0 -> tuple
node x proj 0 p -> f64[]
node f const 0 -> f32[]
node n tuple 0 f x -> tuple
return {part}
region main
node c input 0 -> f64[]
node p tuple 0 c c -> tuple
node d while 0 p -> tuple @test @body bound=0
return d"
        ));
        if actual.is_ok() != good {
            wrong.push(format!("nested {part}: {actual:?}"))
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

/// Only a selection reads a float as a truth value.
#[test]
fn a_branch_is_chosen_by_a_boolean_scalar() {
    let mut wrong = vec![];
    for (ty, expected) in [
        ("bool[]", Ok(())),
        ("bool[1]", Err(Error::ShapeMismatch)),
        ("f16[]", Err(Error::ShapeMismatch)),
        ("bf16[]", Err(Error::ShapeMismatch)),
        ("f32[]", Err(Error::ShapeMismatch)),
        ("f64[]", Err(Error::ShapeMismatch)),
        ("i32[]", Err(Error::ShapeMismatch)),
    ] {
        for word in [0, 1] {
            // No literal has 64 bits.
            let (first, step) = match ty {
                "f64[]" => ("f32[]", "node b convert 0 a -> f64[]"),
                _ => (ty, "node b stop_gradient 0 a -> TY"),
            };
            let actual = outcome(&format!(
                "in f64[] 3ff0000000000000
region plain
node c param 0 -> f64[]
return c
region main
node c input 0 -> f64[]
node a const {word} -> {first}
{}
node d cond 0 b c -> f64[] @plain @plain
return d",
                step.replace("TY", ty)
            ));
            if actual != expected {
                wrong.push(format!("{ty} {word}: {actual:?}"))
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// A split without a child would use up its key for nothing.
#[test]
fn a_split_has_a_child() {
    let mut p = Program::default();
    let main = p.regions.entry("main".into()).or_default();
    let mut key = Node::new("input", 0);
    key.results = names("k");
    key.types.push(ty("u32[2]"));
    let mut split = Node::new("rng_split", 0);
    split.args = names("k");
    main.nodes = vec![key, split];
    main.returns = names("k");
    let key = tensor(&["u32[2]", "1", "2"]);
    assert_eq!(reference(&p, &[key]).err(), Some(Error::SettingInvalid));
}
