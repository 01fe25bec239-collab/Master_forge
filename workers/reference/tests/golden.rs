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
region body
node old param 0 -> i32[]
return old
region main
node old input 0 -> i32[]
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
            "node h add 0 c x -> f64[]
node i const 127 -> i8[]
node j add 0 i i -> i8[]
node k convert 0 j -> f64[]
node y add 0 h k -> f64[]",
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

/// One region with a value, two keys and their successor. It is the branch that
/// runs or the one that does not.
fn branch(runs: bool, body: &str) -> Result<(), Error> {
    let (body, more) = body.split_once("\nregion ").unwrap_or((body, ""));
    outcome(&format!(
        "in f64[] 3ff0000000000000
in u32[2] 1 2
in u32[2] 3 4
region plain
node c param 0 -> f64[]
node k param 1 -> u32[2]
node i const 0 -> u32[]
node z fold_in 0 k i -> u32[2]
return c z
region loop
node c param 0 -> f64[]
return c
region less
node c param 0 -> f64[]
node b lt 0 c c -> bool[]
return b
region false
node b const 0 -> bool[]
return b
region body
node c param 0 -> f64[]
node k param 1 -> u32[2]
node q param 2 -> u32[2]
node i const 0 -> u32[]
{body}
return y z
region {}
region main
node c input 0 -> f64[]
node k input 1 -> u32[2]
node q input 2 -> u32[2]
node i const 0 -> u32[]
node b const {} -> bool[]
node y,z cond 0 b c k q -> f64[] u32[2] @body @plain
return y z",
        if more.is_empty() { "spare" } else { more },
        u8::from(runs)
    ))
}

/// The registry follows each value from its source to its last use. The same
/// programs are refused here, whether or not the region runs.
#[test]
fn each_region_follows_its_values() {
    let key = "node y neg 0 c -> f64[]
node z fold_in 0 k i -> u32[2]";
    let mut wrong = vec![];
    for (rule, body, expected) in [
        ("a key goes on", key.to_string(), Ok(())),
        (
            "both children of a split",
            "node y neg 0 c -> f64[]
node a,b rng_split 2 k -> u32[2] u32[2]
node t tuple 0 a b -> tuple
node z proj 1 t -> u32[2]"
                .into(),
            Ok(()),
        ),
        (
            "a key is used once",
            "node y neg 0 c -> f64[]
node a fold_in 0 k i -> u32[2]
node b fold_in 0 k i -> u32[2]
node t tuple 0 a b -> tuple
node z proj 1 t -> u32[2]"
                .into(),
            Err(Error::InvalidProgram),
        ),
        (
            "a key has one parameter node",
            "node y neg 0 c -> f64[]
node again param 1 -> u32[2]
node a fold_in 0 k i -> u32[2]
node b fold_in 0 again i -> u32[2]
node t tuple 0 a b -> tuple
node z proj 1 t -> u32[2]"
                .into(),
            Err(Error::InvalidProgram),
        ),
        (
            "a key is no number",
            format!("{key}\nnode r convert 0 k -> f64[2]"),
            Err(Error::ShapeMismatch),
        ),
        (
            "a number is no key",
            "node y neg 0 c -> f64[]
node a const 1 -> u32[2]
node z fold_in 0 a i -> u32[2]"
                .into(),
            Err(Error::ShapeMismatch),
        ),
        (
            "a split has as many children as its setting says",
            "node y neg 0 c -> f64[]\nnode z rng_split 2 k -> u32[2]".into(),
            Err(Error::ShapeMismatch),
        ),
        (
            "a large split is refused before it takes memory",
            "node y neg 0 c -> f64[]\nnode z rng_split 4294967295 k -> u32[2]".into(),
            Err(Error::ShapeMismatch),
        ),
        (
            "a fold takes one u32",
            "node y neg 0 c -> f64[]\nnode z fold_in 0 k c -> u32[2]".into(),
            Err(Error::ShapeMismatch),
        ),
        (
            "an operation has as many results as it declares",
            format!("{key}\nnode r tuple 0 c c -> tuple tuple"),
            Err(Error::ShapeMismatch),
        ),
        (
            "a parameter has its declared type",
            format!("{key}\nnode r param 0 -> f64[3]"),
            Err(Error::ShapeMismatch),
        ),
        (
            "two branches have one type",
            "node b const 1 -> bool[]
node d cond 0 b q c -> f64[] @first @second
node y neg 0 c -> f64[]
node z fold_in 0 k i -> u32[2]
region first
node q param 0 -> u32[2]
return q
region second
node c param 1 -> f64[]
return c"
                .into(),
            Err(Error::ShapeMismatch),
        ),
        (
            "a scan has one answer for each step",
            "node o const 0 -> f32[0]
node xs convert 0 o -> f64[0]
node y,ys scan 0 c xs -> f64[] f64[1] @both
node z fold_in 0 k i -> u32[2]
region both
node c param 0 -> f64[]
return c c"
                .into(),
            Err(Error::ShapeMismatch),
        ),
        (
            "a region is closed",
            "node o input 0 -> f64[]
node y add 0 c o -> f64[]
node z fold_in 0 k i -> u32[2]"
                .into(),
            Err(Error::InvalidProgram),
        ),
        (
            "a region does not read the state",
            format!("{key}\nnode s state_in 0 -> f64[]"),
            Err(Error::InvalidProgram),
        ),
        (
            "a region does not write the state",
            "node y state_out 0 c c -> f64[]
node z fold_in 0 k i -> u32[2]"
                .into(),
            Err(Error::InvalidProgram),
        ),
        (
            "an unread checked sum",
            format!("{key}\nnode j const 1 -> i8[]\nnode r add 0 j j -> i8[]"),
            Err(Error::InvalidProgram),
        ),
        (
            "an unread inexact conversion",
            format!("{key}\nnode r convert 0 c -> i8[]"),
            Err(Error::InvalidProgram),
        ),
        (
            "an unread narrow conversion",
            format!("{key}\nnode j const 1 -> u16[]\nnode r convert 0 j -> f16[]"),
            Err(Error::InvalidProgram),
        ),
        (
            "an unread exact conversion",
            format!("{key}\nnode j const 1 -> u8[]\nnode r convert 0 j -> f16[]"),
            Ok(()),
        ),
        (
            "an unread empty reshape",
            format!("{key}\nnode j const 1 -> f32[0]\nnode r reshape 0 j -> f32[0,1]"),
            Err(Error::InvalidProgram),
        ),
        (
            "an unread loop",
            format!("{key}\nnode r while 0 c -> f64[] @less @loop bound=0"),
            Err(Error::InvalidProgram),
        ),
        (
            "an unread loop without a step",
            format!("{key}\nnode r while 0 c -> f64[] @false @loop bound=0"),
            Ok(()),
        ),
        (
            "an unread call of a region that can fail",
            format!(
                "{key}\nnode r call 0 c -> i8[] @sum
region sum
node j const 1 -> i8[]
node r add 0 j j -> i8[]
return r"
            ),
            Err(Error::InvalidProgram),
        ),
        (
            "two loops in order",
            "node a while 0 c -> f64[] @less @loop bound=0
node y while 0 a -> f64[] @less @loop bound=0
node z fold_in 0 k i -> u32[2]"
                .into(),
            Ok(()),
        ),
        (
            "two loops without an order",
            "node a while 0 c -> f64[] @less @loop bound=0
node b while 0 c -> f64[] @less @loop bound=0
node y add 0 a b -> f64[]
node z fold_in 0 k i -> u32[2]"
                .into(),
            Err(Error::InvalidProgram),
        ),
        (
            "a predicate without an end",
            "node y while 0 c -> f64[] @test @loop bound=0
node z fold_in 0 k i -> u32[2]
region test
node c param 0 -> f64[]
node d while 0 c -> f64[] @less @loop bound=0
node b lt 0 d d -> bool[]
return b"
                .into(),
            Err(Error::InvalidProgram),
        ),
        (
            "a predicate does not touch a key",
            "node t tuple 0 c k -> tuple
node r while 0 t -> tuple @test @same bound=0
node y proj 0 r -> f64[]
node a proj 1 r -> u32[2]
node z fold_in 0 a i -> u32[2]
region test
node t param 0 -> tuple
node c proj 0 t -> f64[]
node b lt 0 c c -> bool[]
return b
region same
node t param 0 -> tuple
return t"
                .into(),
            Err(Error::InvalidProgram),
        ),
        (
            "a loop does not repeat a key",
            "node y while 0 c k -> f64[] @false @draw bound=0
node z fold_in 0 q i -> u32[2]
region draw
node c param 0 -> f64[]
node k param 1 -> u32[2]
node i const 0 -> u32[]
node a fold_in 0 k i -> u32[2]
node t tuple 0 c a -> tuple
node d proj 0 t -> f64[]
return d"
                .into(),
            Err(Error::InvalidProgram),
        ),
        (
            "a scan does not repeat a key",
            "node o const 0 -> f32[0]
node xs convert 0 o -> f64[0]
node y,ys scan 0 c xs k -> f64[] f64[0] @draw
node z fold_in 0 q i -> u32[2]
region draw
node c param 0 -> f64[]
node k param 2 -> u32[2]
node i const 0 -> u32[]
node a fold_in 0 k i -> u32[2]
node t tuple 0 c a -> tuple
node d proj 0 t -> f64[]
return d d"
                .into(),
            Err(Error::InvalidProgram),
        ),
    ]
    .into_iter()
    .chain(
        [
            ("ports 0 1", Ok(())),
            ("ports 1 0", Err(Error::InvalidProgram)),
        ]
        .map(|(order, expected)| {
            // Two keys in one carry keep their places.
            let (first, second) = if order.ends_with("0 1") {
                (0, 1)
            } else {
                (1, 0)
            };
            (
                order,
                format!(
                    "node t tuple 0 k q -> tuple
node r while 0 t -> tuple @false @move bound=0
node y neg 0 c -> f64[]
node a proj 0 r -> u32[2]
node b proj 1 r -> u32[2]
node d fold_in 0 a i -> u32[2]
node e fold_in 0 b i -> u32[2]
node s tuple 0 d e -> tuple
node z proj 0 s -> u32[2]
region move
node t param 0 -> tuple
node a proj {first} t -> u32[2]
node b proj {second} t -> u32[2]
node n tuple 0 a b -> tuple
return n"
                ),
                expected,
            )
        }),
    ) {
        for runs in [true, false] {
            let actual = branch(runs, &body);
            if actual != expected {
                wrong.push(format!("{rule} runs={runs}: {actual:?}, not {expected:?}"))
            }
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

/// The state flows from its read to one write or to the end of the program. A
/// scan may carry it. The frozen case starts a scan from the stored value and
/// writes what this scan, or a chain of scans, makes of it. It stays as it is.
#[test]
fn the_state_has_one_way_through_the_program() {
    let fault = Err(Error::InvalidProgram);
    let mut wrong = vec![];
    for (rule, main, expected) in [
        ("write", "node t state_out 0 s v -> f64[]\nreturn t", Ok(())),
        ("read only", "return s", Ok(())),
        (
            "through a tuple",
            "node p tuple 0 v s -> tuple
node o proj 1 p -> f64[]
node t state_out 0 o v -> f64[]
return t",
            Ok(()),
        ),
        (
            "through a scan",
            "node o,ys scan 0 s xs -> f64[] f64[0] @keep
node t state_out 0 o v -> f64[]
return t ys",
            Ok(()),
        ),
        (
            "start of a scan",
            "node o,ys scan 0 s xs -> f64[] f64[0] @sum
node t state_out 0 s o -> f64[]
return t ys",
            Ok(()),
        ),
        (
            "two writes",
            "node t state_out 0 s v -> f64[]\nnode u state_out 0 s v -> f64[]\nreturn t u",
            fault.clone(),
        ),
        (
            "write after a write",
            "node t state_out 0 s v -> f64[]\nnode u state_out 0 t v -> f64[]\nreturn u",
            fault.clone(),
        ),
        (
            "old and new state",
            "node t state_out 0 s v -> f64[]\nreturn s t",
            fault.clone(),
        ),
        (
            "two reads",
            "node r state_in 0 -> f64[]\nreturn s r",
            fault.clone(),
        ),
        ("unread state", "return v", fault.clone()),
        (
            "unread write",
            "node t state_out 0 s v -> f64[]\nreturn v",
            fault.clone(),
        ),
        (
            "write of a value that is no state",
            "node t state_out 0 v v -> f64[]\nreturn s t",
            fault.clone(),
        ),
        (
            "the written state is no operand",
            "node t state_out 0 s v -> f64[]\nnode p tuple 0 t v -> tuple\nreturn p",
            fault.clone(),
        ),
        (
            "the written state starts no scan",
            "node t state_out 0 s v -> f64[]
node o,ys scan 0 t xs -> f64[] f64[0] @keep
return o ys",
            fault.clone(),
        ),
        (
            "a called region reads the state",
            "node o call 0 -> f64[] @read\nreturn s o",
            fault.clone(),
        ),
        (
            "the state keeps its type",
            "node t state_out 0 s xs -> f64[]\nreturn t",
            Err(Error::ShapeMismatch),
        ),
        (
            "the state ends on its own",
            "node p tuple 0 s v -> tuple\nreturn p",
            fault.clone(),
        ),
        (
            "part of a tuple is lost",
            "node p tuple 0 v s -> tuple\nnode o proj 0 p -> f64[]\nreturn o",
            fault.clone(),
        ),
        (
            "the state is no number",
            "node o add 0 s v -> f64[]\nnode t state_out 0 s o -> f64[]\nreturn t",
            Err(Error::ShapeMismatch),
        ),
        (
            "a scan that only reads",
            "node o,ys scan 0 s xs -> f64[] f64[0] @sum\nreturn o ys",
            Err(Error::ShapeMismatch),
        ),
        (
            "a scan gets the state beside its carry",
            "node o,ys scan 0 v xs s -> f64[] f64[0] @sum\nreturn o ys",
            fault.clone(),
        ),
        (
            "call",
            "node o call 0 s -> f64[] @one\nreturn o",
            fault.clone(),
        ),
        (
            "cond",
            "node b const 1 -> bool[]
node o cond 0 b s -> f64[] @one @one
return o",
            fault.clone(),
        ),
        (
            "while",
            "node o while 0 s -> f64[] @false @one bound=0\nreturn o",
            fault.clone(),
        ),
        (
            "write in a scan without steps",
            "node o,ys scan 0 s xs -> f64[] f64[0] @write\nreturn o ys",
            fault.clone(),
        ),
        (
            "write in a predicate that is not chosen",
            "node o while 0 v -> f64[] @test @one bound=0\nreturn s o",
            fault.clone(),
        ),
        (
            "the state after a scan is not written",
            "node o,ys scan 0 s xs -> f64[] f64[0] @keep\nreturn o ys",
            fault.clone(),
        ),
        (
            "read beside a scan that computes",
            "node o,ys scan 0 s xs -> f64[] f64[0] @sum\nreturn s ys",
            Err(Error::ShapeMismatch),
        ),
        ("read beside another result", "return s v", fault.clone()),
        (
            "read behind a projection",
            "node p tuple 0 s -> tuple\nnode o proj 0 p -> f64[]\nreturn o",
            fault.clone(),
        ),
        (
            "start of a chain of scans",
            "node o,ys scan 0 s xs -> f64[] f64[0] @sum
node p,zs scan 0 o xs -> f64[] f64[0] @sum
node t state_out 0 s p -> f64[]
return t ys zs",
            Ok(()),
        ),
        (
            "another write before the scan",
            "node t state_out 0 s v -> f64[]
node o,ys scan 0 s xs -> f64[] f64[0] @keep
return t o ys",
            fault.clone(),
        ),
        (
            "another write after the scan",
            "node o,ys scan 0 s xs -> f64[] f64[0] @keep
node t state_out 0 s v -> f64[]
return t o ys",
            fault.clone(),
        ),
        (
            "another write before the scan that computes",
            "node t state_out 0 s v -> f64[]
node o,ys scan 0 s xs -> f64[] f64[0] @sum
return t o ys",
            Err(Error::ShapeMismatch),
        ),
        (
            "another write after the scan that computes",
            "node o,ys scan 0 s xs -> f64[] f64[0] @sum
node t state_out 0 s v -> f64[]
return t o ys",
            Err(Error::ShapeMismatch),
        ),
        (
            "another write and a dropped carry",
            "node o,ys scan 0 s xs -> f64[] f64[0] @keep
node t state_out 0 s v -> f64[]
return t ys",
            fault.clone(),
        ),
        (
            "another write and a carry in use",
            "node o,ys scan 0 s xs -> f64[] f64[0] @keep
node p add 0 o v -> f64[]
node t state_out 0 s v -> f64[]
return t p ys",
            Err(Error::ShapeMismatch),
        ),
        (
            "the write of a carry that is returned too",
            "node o,ys scan 0 s xs -> f64[] f64[0] @keep
node t state_out 0 s o -> f64[]
return t o ys",
            Err(Error::ShapeMismatch),
        ),
        (
            "the write of a carry that starts another scan too",
            "node o,ys scan 0 s xs -> f64[] f64[0] @keep
node p,zs scan 0 o xs -> f64[] f64[0] @keep
node t state_out 0 s o -> f64[]
return t p ys zs",
            Err(Error::ShapeMismatch),
        ),
        (
            "the write of a scan that starts elsewhere",
            "node o,ys scan 0 s xs -> f64[] f64[0] @keep
node p,zs scan 0 v xs -> f64[] f64[0] @keep
node t state_out 0 s p -> f64[]
return t o ys zs",
            fault.clone(),
        ),
        (
            "the write of a carry behind a tuple",
            "node o,ys scan 0 s xs -> f64[] f64[0] @keep
node p tuple 0 o -> tuple
node r proj 0 p -> f64[]
node t state_out 0 s r -> f64[]
return t ys",
            Err(Error::ShapeMismatch),
        ),
        (
            "the write of a carry behind a call",
            "node o,ys scan 0 s xs -> f64[] f64[0] @keep
node r call 0 o -> f64[] @one
node t state_out 0 s r -> f64[]
return t ys",
            fault.clone(),
        ),
        (
            "start of a scan that nobody reads",
            "node o,ys scan 0 s xs -> f64[] f64[0] @sum
node t state_out 0 s v -> f64[]
return t",
            Err(Error::ShapeMismatch),
        ),
        (
            "start of two scans",
            "node o,ys scan 0 s xs -> f64[] f64[0] @sum
node p,zs scan 0 s xs -> f64[] f64[0] @sum
node t state_out 0 s o -> f64[]
return t ys zs",
            Err(Error::ShapeMismatch),
        ),
        (
            "start of a scan whose state is written through a tuple",
            "node o,ys scan 0 s xs -> f64[] f64[0] @sum
node p tuple 0 s -> tuple
node r proj 0 p -> f64[]
node t state_out 0 r o -> f64[]
return t ys",
            Err(Error::ShapeMismatch),
        ),
    ] {
        let actual = outcome(&format!(
            "in f64[] 3ff0000000000000
in f64[] 4000000000000000
in f64[0]
region one
node c param 0 -> f64[]
return c
region false
node b const 0 -> bool[]
return b
region keep
node c param 0 -> f64[]
node x param 1 -> f64[]
return c x
region sum
node c param 0 -> f64[]
node x param 1 -> f64[]
node y add 0 c x -> f64[]
return y y
region read
node s state_in 0 -> f64[]
return s
region write
node c param 0 -> f64[]
node x param 1 -> f64[]
node y state_out 0 c x -> f64[]
return y x
region no
node c param 0 -> f64[]
node b const 0 -> bool[]
return b
region store
node c param 0 -> f64[]
node y state_out 0 c c -> f64[]
node b lt 0 y y -> bool[]
return b
region test
node c param 0 -> f64[]
node b const 1 -> bool[]
node r cond 0 b c -> bool[] @no @store
return r
region main
node s state_in 0 -> f64[]
node v input 1 -> f64[]
node xs input 2 -> f64[0]
{main}"
        ));
        if actual != expected {
            wrong.push(format!("{rule}: {actual:?}, not {expected:?}"))
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

/// Which input is a key follows from its use, also behind a choice of two.
#[test]
fn an_input_is_a_key_by_its_use() {
    for (after, expected) in [
        ("return r", Ok(())),
        ("node z fold_in 0 r i -> u32[2]\nreturn z", Ok(())),
        ("node z add 0 r r -> u32[2]\nreturn z", Ok(())),
        (
            "node z fold_in 0 r i -> u32[2]\nreturn z q",
            Err(Error::InvalidProgram),
        ),
        (
            "node z fold_in 0 r i -> u32[2]\nnode n add 0 q q -> u32[2]\nreturn z n",
            Err(Error::ShapeMismatch),
        ),
        (
            "node m input 1 -> u32[2]
node z fold_in 0 r i -> u32[2]
node n fold_in 0 m i -> u32[2]
return z n",
            Err(Error::InvalidProgram),
        ),
    ] {
        let actual = outcome(&format!(
            "in u32[2] 1 2
in u32[2] 3 4
region left
node k param 0 -> u32[2]
return k
region right
node q param 1 -> u32[2]
return q
region main
node k input 0 -> u32[2]
node q input 1 -> u32[2]
node i const 0 -> u32[]
node b const 1 -> bool[]
node r cond 0 b k q -> u32[2] @left @right
{after}"
        ));
        assert_eq!(actual, expected, "{after}");
    }
}

/// Inside a region a key is a field of a parameter. A loop gives back each field
/// in its place, also a loop without steps. That the caller has one source
/// for two of them does not matter there.
#[test]
fn two_keys_do_not_change_places() {
    let fault = Err(Error::InvalidProgram);
    let mut wrong = vec![];
    let pack = "node t tuple 0 a b -> tuple\n";
    let lose = "node p proj 0 z -> u32[2]\nnode q proj 1 z -> u32[2]\nreturn p q";
    for (loops, line) in [
        ("while", "node z while 0 t -> tuple @no @BODY bound=0\n"),
        ("scan", "node z,ys scan 0 t xs -> tuple f64[0] @BODY\n"),
    ] {
        for (rule, body, inner, split, expected) in [
            ("same places", "keep", true, true, Ok(())),
            ("children of one split", "swap", false, true, Ok(())),
            ("two inputs", "swap", false, false, fault.clone()),
            (
                "called with two children",
                "swap",
                true,
                true,
                fault.clone(),
            ),
            ("called with two inputs", "swap", true, false, fault.clone()),
            ("chosen by a branch", "choose", true, true, Ok(())),
            ("one key for both", "double", true, true, fault.clone()),
        ] {
            let body = format!("{body}_{loops}");
            let work = format!("{pack}{}{lose}", line.replace("BODY", &body));
            let keys = if split {
                "node k input 0 -> u32[2]\nnode a,b rng_split 2 k -> u32[2] u32[2]"
            } else {
                "node a input 0 -> u32[2]\nnode b input 1 -> u32[2]
node i const 0 -> u32[]"
            };
            let main = if inner {
                "node p,q call 0 a b xs -> u32[2] u32[2] @inner\nreturn p q"
            } else {
                &work
            };
            // An input that is a key by its use only.
            let main = if split {
                main.to_string()
            } else {
                main.replace(
                    "return p q",
                    "node r fold_in 0 p i -> u32[2]\nnode s fold_in 0 q i -> u32[2]\nreturn r s",
                )
            };
            let mut bodies = String::new();
            for (name, params, result) in [
                ("while", "", ""),
                ("scan", "node x param 1 -> f64[]\n", " x"),
            ] {
                for (body, back) in [
                    ("keep", "node y tuple 0 a b -> tuple"),
                    ("swap", "node y tuple 0 b a -> tuple"),
                    (
                        "double",
                        "node c,d rng_split 2 a -> u32[2] u32[2]\nnode y tuple 0 c d -> tuple",
                    ),
                    (
                        "choose",
                        "node f const 1 -> bool[]
node c,d cond 0 f a b -> u32[2] u32[2] @one @two
node y tuple 0 c d -> tuple",
                    ),
                ] {
                    bodies += &format!(
                        "region {body}_{name}
node t param 0 -> tuple
{params}node a proj 0 t -> u32[2]
node b proj 1 t -> u32[2]
{back}
return y{result}
"
                    );
                }
            }
            let actual = outcome(&format!(
                "in u32[2] 1 2
in u32[2] 3 4
in f64[0]
region no
node b const 0 -> bool[]
return b
region one
node a param 0 -> u32[2]
node b param 1 -> u32[2]
return a b
region two
node a param 0 -> u32[2]
node b param 1 -> u32[2]
return b a
{bodies}region inner
node a param 0 -> u32[2]
node b param 1 -> u32[2]
node xs param 2 -> f64[0]
{work}
region main
{keys}
node xs input 2 -> f64[0]
{main}"
            ));
            if actual != expected {
                wrong.push(format!("{loops}, {rule}: {actual:?}, not {expected:?}"))
            }
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

/// The work of the check does not grow with keys times nodes.
#[test]
fn a_program_may_have_many_keys() {
    let (mut p, count) = (Program::default(), 1000);
    let main = p.regions.entry("main".into()).or_default();
    let mut node = |op: &str, word, args: Vec<String>, result: String, t: &str| {
        let mut n = Node::new(op, word);
        (n.args, n.results, n.types) = (args, vec![result], vec![ty(t)]);
        main.nodes.push(n)
    };
    node("const", 0, vec![], "i".into(), "u32[]");
    for j in 0..count {
        node("input", j, vec![], format!("k{j}"), "u32[2]");
        node(
            "fold_in",
            0,
            vec![format!("k{j}"), "i".into()],
            format!("z{j}"),
            "u32[2]",
        );
    }
    main.returns = (0..count).map(|j| format!("z{j}")).collect();
    let keys = vec![tensor(&["u32[2]", "1", "2"]); count as usize];
    assert_eq!(
        reference(&p, &keys).map(|r| r.outputs.len()).ok(),
        Some(1000)
    );
}

/// The registry has the same limit. A tuple, a state and a shape each add one
/// level to the value inside. A key has no shape.
#[test]
fn a_tuple_has_at_most_64_levels() {
    let mut wrong = vec![];
    for (leaf, key, most) in [
        ("f64[]", false, 63),
        ("f64[2]", false, 62),
        ("u32[2]", false, 62),
        ("u32[2]", true, 63),
    ] {
        for (levels, expected) in [(most, Ok(())), (most + 1, Err(Error::Budget))] {
            let mut body = format!("region main\nnode t0 input 0 -> {leaf}\n");
            for i in 0..levels {
                body += &format!("node t{} tuple 0 t{i} -> tuple\n", i + 1);
            }
            let mut last = format!("t{levels}");
            if key {
                for i in (0..levels).rev() {
                    let ty = if i == 0 { leaf } else { "tuple" };
                    body += &format!("node p{i} proj 0 {last} -> {ty}\n");
                    last = format!("p{i}");
                }
                body += &format!("node i const 0 -> u32[]\nnode y fold_in 0 {last} i -> u32[2]\n");
                last = "y".into();
            }
            body += &format!("return {last}\n");
            let input = match leaf {
                "f64[]" => tensor(&[leaf, "0000000000000000"]),
                "f64[2]" => tensor(&[leaf, "0000000000000000", "0000000000000000"]),
                _ => tensor(&[leaf, "1", "2"]),
            };
            let program = read(&format!("levels tuple word 0\n{body}end")).0;
            let actual = reference(&program, &[input]).map(drop);
            if actual != expected {
                wrong.push(format!("{leaf} key={key} {levels}: {actual:?}"))
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The results of an operation that runs a region are the parts of one more
/// tuple. The registry counts it too.
#[test]
fn the_result_of_a_region_adds_a_level() {
    let mut wrong = vec![];
    for (op, line) in [
        ("call", "node z call 0 T -> tuple @body"),
        ("cond", "node z cond 0 b T -> tuple @body @body"),
        ("while", "node z while 0 T -> tuple @no @body bound=0"),
        ("scan", "node z,ys scan 0 T xs -> tuple f64[0] @step"),
    ] {
        for (levels, expected) in [(62, Ok(())), (63, Err(Error::Budget))] {
            let mut body = String::new();
            for i in 0..levels {
                body += &format!("node t{} tuple 0 t{i} -> tuple\n", i + 1);
            }
            let line = line.replace('T', &format!("t{levels}"));
            let actual = outcome(&format!(
                "in f64[] 3ff0000000000000
in f64[0]
region no
node b const 0 -> bool[]
return b
region body
node c param 0 -> tuple
return c
region step
node c param 0 -> tuple
node x param 1 -> f64[]
return c x
region main
node t0 input 0 -> f64[]
node xs input 1 -> f64[0]
node b const 1 -> bool[]
{body}{line}
return z"
            ));
            if actual != expected {
                wrong.push(format!("{op} {levels}: {actual:?}"))
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The registry has the same limit and says the same. A thread of a test has a
/// quarter of the stack of a program.
#[test]
fn regions_nest_at_most_64_levels() {
    let deep = "regions run one another more than 64 levels deep, \
                put the inner ones into the regions that run them";
    let mut wrong = vec![];
    for (op, params, results, line) in [
        ("call", "", "c", "node y call 0 c -> f64[] @NEXT"),
        (
            "cond",
            "node b const 1 -> bool[]\n",
            "c",
            "node y cond 0 b c -> f64[] @NEXT @NEXT",
        ),
        (
            "while",
            "",
            "c",
            "node y while 0 c -> f64[] @no @NEXT bound=0",
        ),
        (
            "scan",
            "node xs const 0 -> f32[1]\nnode x param 1 -> f64[]\n",
            "c x",
            "node xt convert 0 xs -> f64[1]\nnode y,ys scan 0 c xt -> f64[] f64[1] @NEXT",
        ),
    ] {
        for (levels, expected) in [(64, Ok(())), (65, Err(Error::Unsupported(deep.into())))] {
            let mut regions = String::from("region no\nnode b const 0 -> bool[]\nreturn b\n");
            for level in 0..=levels {
                let name = if level == 0 {
                    "main".into()
                } else {
                    format!("r{level}")
                };
                let leaf = if level == 0 { "input" } else { "param" };
                let mut params = params.to_string();
                if level == 0 {
                    params = params.replace("node x param 1 -> f64[]\n", "")
                }
                regions += &format!("region {name}\nnode c {leaf} 0 -> f64[]\n{params}");
                if level < levels {
                    regions += &line.replace("NEXT", &format!("r{}", level + 1));
                    let back = results.replace('c', "y");
                    let back = if level == 0 { "y" } else { back.as_str() };
                    regions += &format!("\nreturn {back}\n");
                } else {
                    regions += &format!("return {results}\n")
                }
            }
            let actual = outcome(&format!(
                "in f64[] 3ff0000000000000\n{}",
                regions.trim_end()
            ));
            if actual != expected {
                wrong.push(format!("{op} {levels}: {actual:?}"))
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The levels count from the program, also for a region that was seen before on
/// a higher level. The first operation has a branch that never runs.
#[test]
fn a_shared_region_nests_at_most_64_levels() {
    let deep = Err(Error::Unsupported(
        "regions run one another more than 64 levels deep, \
         put the inner ones into the regions that run them"
            .into(),
    ));
    let mut wrong = vec![];
    for (first, expected) in [(24, Ok(())), (25, deep)] {
        // The chain p runs q, and q runs r.
        let mut regions = String::from("region plain\nnode c param 0 -> f64[]\nreturn c\n");
        for (chain, levels, next) in [("p", first, "q1"), ("q", 20, "r1"), ("r", 20, "plain")] {
            for level in 1..=levels {
                let inner = format!("{chain}{}", level + 1);
                let inner = if level < levels { &inner } else { next };
                // The region without another one is a level too.
                if chain == "r" && level == levels {
                    regions += &format!("region r{level}\nnode c param 0 -> f64[]\nreturn c\n")
                } else {
                    regions += &format!(
                        "region {chain}{level}\nnode c param 0 -> f64[]\nnode y call 0 c -> f64[] @{inner}\nreturn y\n"
                    )
                }
            }
        }
        for order in ["pqr", "prq", "qpr", "qrp", "rpq", "rqp"] {
            let mut main =
                String::from("region main\nnode c input 0 -> f64[]\nnode b const 1 -> bool[]\n");
            for chain in order.chars() {
                main += &format!("node {chain} cond 0 b c -> f64[] @plain @{chain}1\n")
            }
            let actual = outcome(&format!(
                "in f64[] 3ff0000000000000\n{regions}{main}return p q r"
            ));
            if actual != expected {
                wrong.push(format!("{order} {first}: {actual:?}"))
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The deepest part of a shared region counts, wherever it stands: in one of the
/// two regions of an operation, or in one of two operations. Nothing here runs.
#[test]
fn the_deepest_part_of_a_shared_region_counts() {
    let deep = Err(Error::Unsupported(
        "regions run one another more than 64 levels deep, \
         put the inner ones into the regions that run them"
            .into(),
    ));
    let cond = |regions| format!("node b const 1 -> bool[]\nnode y cond 0 b c -> f64[] {regions}");
    let calls = |first, last| {
        format!("node x call 0 c -> f64[] @{first}\nnode y call 0 x -> f64[] @{last}")
    };
    // The region d1 has 20 levels. The predicate runs d2, so it has 20 too.
    let forks = [
        ("cond, first branch", cond("@d1 @plain")),
        ("cond, last branch", cond("@plain @d1")),
        (
            "while, predicate",
            "node y while 0 c -> f64[] @test @plain bound=0".into(),
        ),
        (
            "while, body",
            "node y while 0 c -> f64[] @no @d1 bound=0".into(),
        ),
        ("first operation", calls("d1", "plain")),
        ("last operation", calls("plain", "d1")),
    ];
    let mut wrong = vec![];
    for (place, fork) in forks {
        for (levels, expected) in [(43, Ok(())), (44, deep.clone())] {
            let mut regions = format!(
                "region plain
node c param 0 -> f64[]
return c
region no
node b const 0 -> bool[]
return b
region test
node c param 0 -> f64[]
node x call 0 c -> f64[] @d2
node b const 0 -> bool[]
return b
region d20
node c param 0 -> f64[]
return c
region fork
node c param 0 -> f64[]
{fork}
return y
"
            );
            // The chain p runs the fork.
            for (chain, count, end) in [("d", 19, "d20"), ("p", levels, "fork")] {
                for level in 1..=count {
                    let next = format!("{chain}{}", level + 1);
                    let next = if level < count { &next } else { end };
                    regions += &format!(
                        "region {chain}{level}\nnode c param 0 -> f64[]\nnode y call 0 c -> f64[] @{next}\nreturn y\n"
                    )
                }
            }
            for order in [["fork", "p1"], ["p1", "fork"]] {
                let [first, last] = order;
                let actual = outcome(&format!(
                    "in f64[] 3ff0000000000000
{regions}region main
node c input 0 -> f64[]
node b const 1 -> bool[]
node x cond 0 b c -> f64[] @plain @{first}
node y cond 0 b c -> f64[] @plain @{last}
return x y"
                ));
                if actual != expected {
                    wrong.push(format!("{place}, {first} first, {levels}: {actual:?}"))
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The size of a type is no question of the values. The registry has the same
/// limits and the reference takes them from there.
#[test]
fn a_type_that_never_runs_has_a_possible_size() {
    let mut wrong = vec![];
    for (ty, expected) in [
        ("f32[1048576,4096]", Ok(())),
        ("f32[4294967294]", Ok(())),
        ("u32[4294967295]", Ok(())),
        ("f32[4294967295,1]", Ok(())),
        ("bool[4294967295,4294967295]", Ok(())),
        ("f32[2147483647,2147483647]", Ok(())),
        ("f32[0,4294967295,4294967295,4294967295]", Ok(())),
        // The one that stands for an old tuple.
        ("f32[4294967295]", Err(Error::Budget)),
        // The bytes or the elements have more than 64 bits.
        ("f32[4294967295,4294967295]", Err(Error::Budget)),
        ("bool[4294967295,4294967295,4294967295]", Err(Error::Budget)),
        // One zero is enough, wherever it stands.
        ("f32[4294967295,4294967295,2,0]", Ok(())),
        // The registry has no such size.
        ("bool[4294967296]", Err(Error::Budget)),
    ] {
        for place in PLACES {
            let results = if place == "scan" { "c x" } else { "c" };
            let node = format!("node big const 0 -> {ty}");
            let actual = outcome(&unrun(place, &node, results));
            if actual != expected {
                wrong.push(format!("{ty} in {place}: {actual:?}, not {expected:?}"))
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The item of a scan has a type that no row has to name. The registry has it as
/// a parameter. A sum of narrow floats is kept in f32, so it needs more bytes.
#[test]
fn a_type_that_no_row_names_has_a_possible_size() {
    let mut wrong = vec![];
    for (item, expected) in [
        ("8", Ok(())),
        ("4294967295,1", Ok(())),
        ("2147483647,2147483647", Ok(())),
        ("4294967295,4294967295,0", Ok(())),
        ("4294967295", Ok(())),
        ("4294967295,4294967295", Err(Error::Budget)),
    ] {
        let step = "node d,ys scan 0 c xs -> f64[] f64[0] @item";
        let region = "region item
node c param 0 -> f64[]
return c c";
        let main = format!(
            "in f64[] 3ff0000000000000
in f32[0,{item}]
{region}
region main
node c input 0 -> f64[]
node xs input 1 -> f32[0,{item}]
{step}
return d ys"
        );
        let mut actual = vec![("main", outcome(&main))];
        for place in PLACES {
            let results = if place == "scan" { "c x" } else { "c" };
            let body = format!("node xs const 0 -> f32[0,{item}]\n{step}");
            let program = unrun(place, &body, results) + "\n" + region;
            actual.push((place, outcome(&program)));
        }
        for (place, actual) in actual {
            if actual != expected {
                wrong.push(format!("{item} in {place}: {actual:?}, not {expected:?}"))
            }
        }
    }
    for (e, n, expected) in [
        ("f16", "2147483648", Err(Error::Budget)),
        ("bf16", "2147483648", Err(Error::Budget)),
        ("f16", "2147483647", Ok(())),
        ("f16", "0", Ok(())),
        ("f32", "2147483647", Ok(())),
    ] {
        let sum = format!("{e}[{n},2147483648]");
        let node = format!(
            "node a const 0 -> {e}[1,{n},2147483648]
node s const 0 -> {sum}
node r reduce_sum 1 a s -> {sum}
node m reduce_max 1 a -> {sum}"
        );
        for place in PLACES {
            let results = if place == "scan" { "c x" } else { "c" };
            let actual = outcome(&unrun(place, &node, results));
            if actual != expected {
                wrong.push(format!("{sum} in {place}: {actual:?}, not {expected:?}"))
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The carry of a scan, a state and a running sum are kept in f32, and so is all
/// that has to have the same type. The registry counts these bytes.
#[test]
fn a_kept_float_has_a_possible_size_in_f32() {
    let large = "[2147483648,2147483648]";
    let regions = "region step
node c param 0 -> f16SIZE
node x param 1 -> f16[]
return c x
region pair
node c param 0 -> tuple
node x param 1 -> f16[]
return c x
region same
node x param 0 -> f16[1]
return x";
    let scan = "node a const 0 -> f16SIZE
node q const 0 -> f16[0]
node d,e scan 0 a q -> f16SIZE f16[0] @step";
    let start = "node a const 0 -> f16[1]
node s const 0 -> f16[1]
node n const 0 -> f16[1,1]
node r reduce_sum 1 n s -> f16[1]";
    let refused = Err(Error::Budget);
    let mut wrong = vec![];
    for (size, body, expected) in [
        (large, scan.to_string(), refused.clone()),
        ("[2147483648,2147483647]", scan.into(), Ok(())),
        ("[2147483648,2147483648,0]", scan.into(), Ok(())),
        (
            large,
            "node a const 0 -> f16SIZE
node b const 0 -> f32[]
node t tuple 0 b a -> tuple
node q const 0 -> f16[0]
node d,e scan 0 t q -> tuple f16[0] @pair"
                .into(),
            refused.clone(),
        ),
        // The operands of a sum have the type of the sum.
        (
            large,
            "node a const 0 -> f16SIZE
node s const 0 -> f16[2147483648]
node r reduce_sum 2 a s -> f16[2147483648]"
                .into(),
            refused.clone(),
        ),
        // So has what is made of the result.
        (
            large,
            format!("{start}\nnode h broadcast 131073 r -> f16SIZE"),
            refused.clone(),
        ),
        // A conversion and a comparison choose their own type.
        (
            large,
            format!(
                "{start}\nnode h broadcast 131073 a -> f16SIZE\nnode i convert 0 h -> bf16SIZE"
            ),
            Ok(()),
        ),
        (
            large,
            format!("{start}\nnode h broadcast 131073 a -> f16SIZE\nnode i lt 0 h h -> boolSIZE"),
            Ok(()),
        ),
        // Two calls of one region are two uses with their own types.
        (
            large,
            format!(
                "{start}
node u call 0 a -> f16[1] @same
node v call 0 r -> f16[1] @same
node h broadcast 131073 u -> f16SIZE"
            ),
            Ok(()),
        ),
        (
            large,
            format!(
                "{start}
node u call 0 a -> f16[1] @same
node v call 0 r -> f16[1] @same
node h broadcast 131073 v -> f16SIZE"
            ),
            refused,
        ),
    ] {
        for place in PLACES {
            let results = if place == "scan" { "c x" } else { "c" };
            let program = unrun(place, &body, results) + "\n" + regions;
            let actual = outcome(&program.replace("SIZE", size));
            if actual != expected {
                wrong.push(format!("{size} in {place}: {body}: {actual:?}"))
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The pass that finds the kept floats draws from the fuel of the run.
#[test]
fn the_floors_and_the_run_have_one_fuel() {
    let run = |floors: bool, elements: u32| {
        let ty = if floors { "f16" } else { "f32" };
        let large = format!(
            "{ty}[2147483648,{}]",
            if floors { 2147483648u32 } else { 1 }
        );
        let many: String = (0..15)
            .map(|i| format!("node a{i} const 0 -> f32[1048576]\n"))
            .collect();
        outcome(&format!(
            "in f32[] 3ff0000000000000
region main
node x input 0 -> f32[]
node b const 0 -> bool[]
{many}node last const 0 -> f32[{elements}]
node y cond 0 b x -> f32[] @never @plain
return y
region never
node p param 0 -> f32[]
node l const 0 -> {large}
return p
region plain
node q param 0 -> f32[]
return q"
        ))
    };
    // The nodes, the scalars and the arrays before the last one.
    let rest = 16 * 1048576 - 15 * 1048576 - (15 + 5) - 4;
    assert_eq!(run(false, rest), Ok(()));
    assert_eq!(run(false, rest + 1), Err(Error::Budget));
    assert_eq!(run(true, rest), Err(Error::Budget));
    assert_eq!(run(true, rest - 1000), Ok(()));
}

/// An array with a zero in its shape has no elements, so it is never too large.
#[test]
fn an_empty_array_runs() {
    for shape in [
        "2097152,0",
        "0,2097152",
        "4294967295,4294967295,4294967295,0",
        "4294967295,0,4294967295,4294967295",
    ] {
        let program = format!(
            "in f32[{shape}]
region main
node x input 0 -> f32[{shape}]
node y square 0 x -> f32[{shape}]
node z reshape 0 y -> f32[0,3]
return x y z"
        );
        assert_eq!(outcome(&program), Ok(()), "{shape}");
    }
    let large = "in f32[]
region main
node x const 0 -> f32[2097152,1]
return x";
    assert_eq!(outcome(large), Err(Error::Budget));
}

/// A slot of the program holds one given value, and an input is a key for all
/// who read it or for none. Also where nothing runs.
#[test]
fn a_slot_has_one_type_and_kind() {
    let mut wrong = vec![];
    for (rule, body, main, expected) in [
        (
            "one type",
            "node y weight 2 -> f64[]\nreturn y",
            "return w o",
            Ok(()),
        ),
        (
            "another type in a branch that never runs",
            "node y weight 2 -> f64[1]\nnode z reshape 0 y -> f64[]\nreturn z",
            "return w o",
            Err(Error::ShapeMismatch),
        ),
        (
            "another type that nobody reads there",
            "node y weight 2 -> f64[1]\nreturn c",
            "return w o",
            Err(Error::ShapeMismatch),
        ),
        (
            "a key and its words",
            "return c",
            "node k input 1 -> u32[2]
node l input 1 -> u32[2]
node j,i rng_split 2 k -> u32[2] u32[2]
node m lt 0 l l -> bool[2]
return w o j m",
            Err(Error::ShapeMismatch),
        ),
        (
            "a key read twice",
            "return c",
            "node k input 1 -> u32[2]
node l input 1 -> u32[2]
node j,i rng_split 2 k -> u32[2] u32[2]
return w o j l",
            Err(Error::InvalidProgram),
        ),
        (
            "a key and a read without a use",
            "return c",
            "node k input 1 -> u32[2]
node l input 1 -> u32[2]
node j,i rng_split 2 k -> u32[2] u32[2]
return w o j",
            Ok(()),
        ),
        (
            "a key and its words where nothing runs",
            "node l input 1 -> u32[2]\nnode m lt 0 l l -> bool[2]\nreturn c",
            "node k input 1 -> u32[2]\nnode j,i rng_split 2 k -> u32[2] u32[2]\nreturn w o j",
            Err(Error::ShapeMismatch),
        ),
        (
            "the words and their key where nothing runs",
            "node l input 1 -> u32[2]\nnode j,i rng_split 2 l -> u32[2] u32[2]\nreturn c",
            "node k input 1 -> u32[2]\nnode m lt 0 k k -> bool[2]\nreturn w o m",
            Err(Error::ShapeMismatch),
        ),
        (
            "a key in both places",
            "node l input 1 -> u32[2]\nnode j,i rng_split 2 l -> u32[2] u32[2]\nreturn c",
            "node k input 1 -> u32[2]\nnode j,i rng_split 2 k -> u32[2] u32[2]\nreturn w o j",
            Ok(()),
        ),
        (
            "the words in both places",
            "node l input 1 -> u32[2]\nnode m lt 0 l l -> bool[2]\nreturn c",
            "node k input 1 -> u32[2]\nnode m lt 0 k k -> bool[2]\nreturn w o m",
            Ok(()),
        ),
        (
            "the words read twice",
            "return c",
            "node k input 1 -> u32[2]\nnode l input 1 -> u32[2]\nreturn w o k l",
            Ok(()),
        ),
    ] {
        let actual = outcome(&format!(
            "in f64[] 3ff0000000000000
in u32[2] 1 2
in f64[] 4000000000000000
region plain
node c param 0 -> f64[]
return c
region body
node c param 0 -> f64[]
{body}
region main
node c input 0 -> f64[]
node w weight 2 -> f64[]
node b const 1 -> bool[]
node o cond 0 b c -> f64[] @plain @body
{main}"
        ));
        if actual != expected {
            wrong.push(format!("{rule}: {actual:?}, not {expected:?}"))
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
