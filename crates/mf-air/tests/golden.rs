//! Every frozen golden case goes through registry admission. The registry and
//! the reference are each compared with the file, never with each other.
use mf_air::{registry::*, *};
use std::collections::{BTreeMap, BTreeSet};

const CASES: &str = include_str!("../../../schemas/inventory/golden-v1.txt");
const PORTS: Error = Error::Invalid("match operand types, arity and result ports");
const SHAPE: Error = Error::Invalid("ShapeMismatch");
const ORDER: Error =
    Error::Invalid("lt and ge need an order, which Boolean operands lack, compare numbers");
const FLOATS: Error =
    Error::Invalid("a reduction takes floats only, convert an integer operand to a float first");

fn array(requested: DType, dims: &[u32], scalar: bool) -> Type {
    let p = Precision {
        requested,
        floor: None,
        unit: None,
    };
    if dims.is_empty() && scalar {
        Type::Scalar(p)
    } else {
        Type::Tensor(p, dims.iter().copied().map(Dim::Lit).collect())
    }
}
/// The golden file writes one form for rank zero. The registry has two.
fn read(s: &str, scalar: bool) -> Type {
    use DType::*;
    let (e, dims) = s.strip_suffix(']').unwrap().split_once('[').unwrap();
    let e = match e {
        "bool" => Bool,
        "f64" => F64,
        "f32" => F32,
        "bf16" => BF16,
        "f16" => F16,
        "f8e4m3" => F8E4M3,
        "f8e5m2" => F8E5M2,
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
    let dims: Vec<_> = dims
        .split_terminator(',')
        .map(|n| n.parse().unwrap())
        .collect();
    array(e, &dims, scalar)
}
fn key() -> Type {
    Type::Key("threefry2x32".into(), 1)
}

/// The parts of a value in the words of the golden file. Rank zero has one
/// form there. A stored state keeps its wrapper, so that it is never mistaken
/// for a value.
fn write(ty: &Type, out: &mut Vec<String>) {
    match ty {
        Type::Scalar(p) => out.push(format!("{:?}[]", p.requested).to_lowercase()),
        Type::Tensor(p, dims) => {
            let dims: Vec<_> = dims
                .iter()
                .map(|d| match d {
                    Dim::Lit(n) => n.to_string(),
                    _ => panic!("{d:?}"),
                })
                .collect();
            out.push(format!("{:?}[{}]", p.requested, dims.join(",")).to_lowercase())
        }
        Type::Key(name, 1) if name == "threefry2x32" => out.push("u32[2]".into()),
        Type::Tuple(parts) => parts.iter().for_each(|t| write(t, out)),
        Type::State(t) => {
            let mut value = vec![];
            write(t, &mut value);
            out.push(format!("state {}", value.join(" ")))
        }
        _ => panic!("{ty:?}"),
    }
}

type Region<'a> = Vec<Vec<&'a str>>;
struct Case<'a> {
    name: &'a str,
    label: String,
    word: u32,
    inputs: Vec<&'a str>,
    outputs: Vec<&'a str>,
    error: Option<&'a str>,
    regions: BTreeMap<&'a str, Region<'a>>,
}
fn parse(text: &str) -> Case<'_> {
    let mut lines = text.lines();
    let head: Vec<_> = lines.next().unwrap().split(' ').collect();
    let mut case = Case {
        name: head[0],
        label: format!("{} {}", head[0], head[1]),
        word: head[3].parse().unwrap(),
        inputs: vec![],
        outputs: vec![],
        error: None,
        regions: BTreeMap::new(),
    };
    let mut region = "";
    for line in lines {
        let p: Vec<_> = line.split(' ').collect();
        match p[0] {
            "in" => case.inputs.push(p[1]),
            "out" => case.outputs.push(p[1]),
            "err" => case.error = Some(p[1]),
            "region" => region = p[1],
            "node" | "return" => case.regions.entry(region).or_default().push(p),
            "end" => break,
            _ => panic!("{line}"),
        }
    }
    case
}

struct Build<'a> {
    b: AirBuilder,
    case: &'a Case<'a>,
    scalar: bool,
    instances: usize,
    wrong: Vec<String>,
}
impl Build<'_> {
    fn ty(&self, s: &str) -> Type {
        // Regions and loops need the plain Boolean scalar.
        read(s, self.scalar || s == "bool[]")
    }
    fn op(&mut self, name: &str, ty: Type, word: u32, args: &[usize]) -> usize {
        let def = lookup(name, 1).unwrap().clone();
        self.b.op(Op::new(def, ty, [word, 0]), args)
    }
    fn type_of(&self, at: usize) -> Type {
        let Kind::Op(op) = &self.b.rows()[at].kind else {
            panic!("not a value")
        };
        op.ty.clone()
    }
    /// A case without a program is one operation on its inputs.
    fn single(&mut self) -> usize {
        let case = self.case;
        let random = matches!(case.name, "rng_split" | "fold_in");
        let types: Vec<_> = case
            .inputs
            .iter()
            .map(|s| match *s {
                "u32[2]" if random => key(),
                "u32[]" if random => read(s, true),
                s => self.ty(s),
            })
            .collect();
        let args: Vec<_> = types
            .iter()
            .enumerate()
            .map(|(i, t)| self.op("input", t.clone(), i as u32, &[]))
            .collect();
        let ty = match (case.name, case.outputs.as_slice()) {
            ("rng_split", outs) => Type::Tuple(match outs {
                [] => vec![types[0].clone(); case.word as usize],
                _ => vec![key(); outs.len()],
            }),
            ("fold_in", _) => types[0].clone(),
            // A refused selection still asks for the type of its values.
            ("where", []) => types[1].clone(),
            (_, []) => types[0].clone(),
            (_, [s]) => self.ty(s),
            _ => panic!("{}", case.label),
        };
        self.op(case.name, ty, case.word, &args)
    }
    fn region(&mut self, name: &str, params: &[Type]) -> usize {
        let case = self.case;
        let mut names: BTreeMap<&str, usize> = BTreeMap::new();
        for p in &case.regions[name] {
            if p[0] == "return" {
                let mut results: Vec<_> = p[1..].iter().map(|s| names[s]).collect();
                if case.name == "state_in" {
                    // A design writes the state it reads before it returns.
                    let state = self.type_of(results[0]);
                    let Type::State(value) = &state else {
                        panic!("state")
                    };
                    let value = self.op("input", *value.clone(), 0, &[]);
                    let mut write = Op::builtin("state_out", state, 0);
                    write.role = Role::State("store".into());
                    write.control = Some(Control::State { delay: 1 });
                    results[0] = self.b.op(write, &[results[0], value]);
                }
                return self.b.region(params, &results);
            }
            let results: Vec<_> = p[1].split(',').collect();
            let (op, word) = (p[2], p[3].parse().unwrap());
            let arrow = p.iter().position(|s| *s == "->").unwrap();
            let args: Vec<_> = p[4..arrow].iter().map(|s| names[s]).collect();
            let given: Vec<_> = args.iter().map(|&i| self.type_of(i)).collect();
            let mut types = vec![];
            let (mut children, mut bound, mut reverse) = (vec![], 0, false);
            for s in &p[arrow + 1..] {
                if let Some(s) = s.strip_prefix('@') {
                    children.push(s)
                } else if let Some(s) = s.strip_prefix("bound=") {
                    bound = s.parse().unwrap()
                } else if *s == "reverse" {
                    reverse = true
                } else if *s == "tuple" {
                    types.push(match op {
                        "param" => params[word as usize].clone(),
                        "tuple" => Type::Tuple(given.clone()),
                        "while" => given[0].clone(),
                        _ => panic!("{op}"),
                    })
                } else if !s.starts_with("axes=") {
                    types.push(self.ty(s))
                }
            }
            // The instance of a region is the second word, as in a sealed design.
            let words = match op {
                "call" | "scan" => [0, word],
                _ => [word, 0],
            };
            let mut row = Op::new(lookup(op, 1).unwrap().clone(), types[0].clone(), words);
            let formals = match op {
                "call" | "while" => given.clone(),
                "cond" => given[1..].to_vec(),
                "scan" => {
                    // The body reads the stored value, one slice and the rest.
                    let Type::Tensor(e, dims) = &given[1] else {
                        panic!("sequence")
                    };
                    row.ty = Type::Tuple(types.clone());
                    row.control = Some(Control::Scan {
                        steps: dims[0].clone(),
                        axis: 0,
                        reverse,
                        carry: 1,
                    });
                    let slice = Type::Tensor(e.clone(), dims[1..].to_vec());
                    let mut v = vec![types[0].clone(), slice];
                    v.extend_from_slice(&given[2..]);
                    v
                }
                _ => vec![],
            };
            match op {
                "cond" => row.control = Some(Control::Cond),
                "while" => {
                    row.ty = Type::Tuple(types.clone());
                    row.control = Some(Control::While {
                        maximum: bound,
                        carry: 1,
                    });
                }
                "state_in" | "state_out" => {
                    row.ty = Type::State(Box::new(types[0].clone()));
                    row.role = Role::State("store".into());
                    if op == "state_out" {
                        row.control = Some(Control::State { delay: 1 })
                    }
                }
                _ => (),
            }
            let children: Vec<_> = children.iter().map(|r| self.region(r, &formals)).collect();
            let y = self.b.apply(row, &children, &args);
            if matches!(p[2], "call" | "scan") {
                // This row against its own line, read again from the file.
                let declared = (p[2], [0, p[3].parse().unwrap()]);
                let Kind::Op(built) = &self.b.rows()[y].kind else {
                    panic!("not a value")
                };
                let built = (built.def.name.as_str(), built.words);
                self.instances += 1;
                if built != declared {
                    self.wrong.push(format!(
                        "{}: node {} is {built:?}, not {declared:?}",
                        case.label, p[1]
                    ));
                }
            }
            if matches!(op, "while" | "scan") {
                for (i, (name, t)) in results.iter().zip(types).enumerate() {
                    let part = self.op("proj", t, i as u32, &[y]);
                    names.insert(name, part);
                }
            } else {
                names.insert(results[0], y);
            }
        }
        panic!("{name} has no return")
    }
}

/// What a type rule can say about the frozen answer.
fn outcome(case: &Case) -> Result<(), Error> {
    let Some(error) = case.error else {
        // registry: refused until a state-read rule exists. No operation turns
        // the stored state of this case into the value that its scan needs.
        return if case.label == "scan cell-linked" {
            Err(PORTS)
        } else {
            Ok(())
        };
    };
    match (error, case.name) {
        // These need the values, or a reference for the described operation.
        ("IntegerOverflow" | "NotExact" | "LoopBoundExceeded" | "Unsupported", _) => Ok(()),
        // The input table belongs to a run, and a packed word cannot repeat an axis.
        ("SettingInvalid", "input" | "weight") | ("AxisRepeated", _) => Ok(()),
        ("SettingInvalid", "param") => {
            Err(Error::Invalid("bind the parameter by position and type"))
        }
        ("SettingInvalid", "proj") => Err(PORTS),
        ("ShapeMismatch", name) => Err(match name {
            "lt" | "ge" | "where" | "matmul" | "reduce_sum" | "broadcast" => SHAPE,
            _ => PORTS,
        }),
        ("SettingInvalid", _) => Err(Error::Invalid("SettingInvalid")),
        ("AxisMissing", _) => Err(Error::Invalid("AxisMissing")),
        ("EmptyAxis", _) => Err(Error::Invalid("EmptyAxis")),
        ("ElementCount", _) => Err(Error::Invalid("ElementCount")),
        ("NotPermutation", _) => Err(Error::Invalid("NotPermutation")),
        _ => panic!("{} {error}", case.label),
    }
}

#[test]
fn every_golden_case_meets_the_registry() {
    let (mut count, mut instances) = (0, 0);
    let (mut wrong, mut seen) = (vec![], BTreeSet::new());
    for text in CASES.split("\ncase ").skip(1) {
        let case = parse(text);
        count += 1;
        seen.insert(case.name);
        if !entry(case.name, 1).unwrap().reference {
            assert_eq!((case.error, case.word), (Some("Unsupported"), 0));
            continue;
        }
        let forms: &[bool] = match case.name {
            "lt" | "ge" | "where" => &[false, true],
            _ => &[false],
        };
        for &scalar in forms {
            let mut build = Build {
                b: AirBuilder::new(),
                case: &case,
                scalar,
                instances: 0,
                wrong: vec![],
            };
            let root = if case.regions.is_empty() {
                let y = build.single();
                build.b.region(&[], &[y])
            } else {
                build.region("main", &[])
            };
            if case.error.is_none() {
                let mut returned = vec![];
                for &i in &build.b.rows()[root].links {
                    write(&build.type_of(i), &mut returned)
                }
                let mut golden: Vec<String> = case.outputs.iter().map(|s| s.to_string()).collect();
                if matches!(case.name, "state_in" | "state_out") || case.label == "scan cell-linked"
                {
                    golden[0].insert_str(0, "state ")
                }
                if returned != golden {
                    wrong.push(format!("{}: {returned:?}, not {golden:?}", case.label))
                }
            }
            // The header names one node of the program and its word.
            let instance = entry(case.name, 1).unwrap().setting == "instance number";
            let mut words = [case.word, 0];
            words.rotate_right(usize::from(instance));
            let named = |r: &Row| matches!(&r.kind, Kind::Op(op) if op.def.name == case.name && op.words == words);
            if !build.b.rows().iter().any(named) {
                wrong.push(format!("{}: no node with its word", case.label))
            }
            instances += build.instances;
            wrong.append(&mut build.wrong);
            let actual = build.b.validate(root);
            if actual != outcome(&case) {
                wrong.push(format!("{} scalar={scalar}: {actual:?}", case.label));
            }
        }
    }
    assert_eq!((count, instances), (430, 24));
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        names().collect::<Vec<_>>()
    );
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

fn graph(name: &str, args: &[Type], result: &Type) -> (AirBuilder, usize) {
    let mut b = AirBuilder::new();
    let inputs: Vec<_> = args
        .iter()
        .enumerate()
        .map(|(i, t)| b.op(Op::builtin("input", t.clone(), i as u32), &[]))
        .collect();
    let y = b.op(Op::builtin(name, result.clone(), 0), &inputs);
    let root = b.region(&[], &[y]);
    (b, root)
}
fn admit(name: &str, args: &[Type], result: &Type) -> Result<(), Error> {
    let (b, root) = graph(name, args, result);
    b.validate(root)
}
const ELEMENTS: [DType; 15] = {
    use DType::*;
    [
        Bool, U8, U16, U32, U64, I8, I16, I32, I64, F8E4M3, F8E5M2, F16, BF16, F32, F64,
    ]
};
const SHAPES: [&[u32]; 6] = [&[], &[1], &[3], &[2, 2], &[0, 1], &[0]];

/// One answer for each pair of elements, as Boolean or as a float.
#[test]
fn a_comparison_answers_each_element() {
    for name in ["lt", "ge"] {
        for operand in ELEMENTS.into_iter().filter(|e| *e != DType::Bool) {
            for shape in SHAPES {
                let x = array(operand, shape, false);
                for result in ELEMENTS {
                    for other in SHAPES {
                        let y = array(result, other, false);
                        let good = shape == other && (result == DType::Bool || result.floating());
                        let expected = if good { Ok(()) } else { Err(SHAPE) };
                        assert_eq!(
                            admit(name, &[x.clone(), x.clone()], &y),
                            expected,
                            "{name} {operand:?}{shape:?} -> {result:?}{other:?}"
                        );
                    }
                }
            }
        }
        let [a, b] = [DType::F32, DType::F64].map(|e| array(e, &[2], false));
        let y = array(DType::Bool, &[2], false);
        assert_eq!(admit(name, &[a.clone(), b], &y), Err(SHAPE));
        assert_eq!(admit(name, &[a], &y), Err(SHAPE));
        for shape in SHAPES {
            let flag = array(DType::Bool, shape, false);
            for result in ELEMENTS {
                let y = array(result, shape, false);
                let actual = admit(name, &[flag.clone(), flag.clone()], &y);
                assert_eq!(actual, Err(ORDER), "{name} -> {y:?}");
            }
        }
    }
}

/// The condition is Boolean or a float, one for each element or one for all.
#[test]
fn a_condition_covers_every_element() {
    for value in [DType::Bool, DType::I32, DType::F32, DType::F64] {
        for shape in SHAPES {
            let x = array(value, shape, false);
            for condition in ELEMENTS {
                for other in SHAPES {
                    let c = array(condition, other, false);
                    let good = (other.is_empty() || shape == other)
                        && (condition == DType::Bool || condition.floating());
                    let expected = if good { Ok(()) } else { Err(SHAPE) };
                    assert_eq!(
                        admit("where", &[c, x.clone(), x.clone()], &x),
                        expected,
                        "where {condition:?}{other:?} {value:?}{shape:?}"
                    );
                }
            }
        }
    }
}

/// Both values and the result have one type. Each of the three is changed on
/// its own, under a condition that fits every shape.
#[test]
fn a_selection_keeps_the_type_of_both_values() {
    let condition = Type::boolean();
    for element in ELEMENTS {
        for shape in SHAPES {
            let good = array(element, shape, false);
            let shapes = SHAPES.into_iter().filter(|s| *s != shape);
            let others = shapes
                .map(|s| array(element, s, false))
                .chain(
                    ELEMENTS
                        .into_iter()
                        .filter(|e| *e != element)
                        .map(|e| array(e, shape, false)),
                )
                .collect::<Vec<_>>();
            for (at, port) in ["first value", "second value", "result"].iter().enumerate() {
                for other in &others {
                    let mut t = [good.clone(), good.clone(), good.clone()];
                    t[at] = other.clone();
                    let [a, b, y] = t;
                    assert_eq!(
                        admit("where", &[condition.clone(), a, b], &y),
                        Err(SHAPE),
                        "{port} {other:?} instead of {good:?}"
                    );
                }
            }
        }
    }
}

/// These speak of rounding or of floats and integers. A Boolean is neither, and
/// a sum of integers has no declared overflow. The largest element is defined
/// by the rules for NaN and the two zeros. The reference has the same list.
#[test]
fn conversions_and_rounded_sums_have_a_domain() {
    use DType::*;
    let admit = |name: &str, word, args: &[Type], y: Type| {
        let mut b = AirBuilder::new();
        let inputs: Vec<_> = args
            .iter()
            .enumerate()
            .map(|(i, t)| b.op(Op::builtin("input", t.clone(), i as u32), &[]))
            .collect();
        let y = b.op(
            Op::new(lookup(name, 1).unwrap().clone(), y, [word, 0]),
            &inputs,
        );
        b.validate(y)
    };
    for e in ELEMENTS {
        let [x, flag] = [e, Bool].map(|e| array(e, &[2], false));
        for (a, y) in [(&x, &flag), (&flag, &x)] {
            assert_eq!(
                admit("convert", 0, std::slice::from_ref(a), y.clone()),
                Err(SHAPE)
            );
        }
        if !e.floating() {
            let [m, s] = [&[2, 2][..], &[]].map(|d| array(e, d, false));
            let three = [m.clone(), m.clone(), m.clone()];
            assert_eq!(admit("matmul", 0, &three, m), Err(SHAPE), "{e:?}");
            let sum = admit("reduce_sum", 1, &[x.clone(), s.clone()], s.clone());
            assert_eq!(sum, Err(FLOATS), "{e:?}");
            assert_eq!(admit("reduce_max", 1, &[x], s), Err(FLOATS), "{e:?}");
        }
    }
}

/// The ordered encoding knows f32 tensors only. A new form either has all its
/// types there or is refused with the reason for the missing one.
#[test]
fn a_form_without_an_encoding_has_no_root() {
    use DType::*;
    let t = |e| array(e, &[3], false);
    let missing = Error::Unsupported("no original encoding for this type, unit or floor");
    for (name, args, result) in [
        ("lt", vec![t(F32), t(F32)], t(Bool)),
        ("ge", vec![t(F32), t(F32)], t(F64)),
        ("lt", vec![t(F64), t(F64)], t(F32)),
        ("ge", vec![t(I32), t(I32)], t(F32)),
        ("where", vec![t(Bool), t(F32), t(F32)], t(F32)),
        ("where", vec![array(F32, &[], true), t(F32), t(F32)], t(F32)),
        ("where", vec![t(F64), t(F32), t(F32)], t(F32)),
        ("where", vec![t(F32), t(F64), t(F64)], t(F64)),
    ] {
        let (b, root) = graph(name, &args, &result);
        assert_eq!(b.validate(root), Ok(()));
        assert_eq!(b.ordered(root), Err(missing.clone()), "{name} {args:?}");
        assert_eq!(b.encode_segment(root), Err(missing.clone()));
    }
    // The shape of the condition and its source are both in the root.
    let mut roots = BTreeSet::new();
    for c in [array(F32, &[], false), t(F32)] {
        let (b, root) = graph("where", &[c, t(F32), t(F32)], &t(F32));
        assert!(roots.insert(b.ordered(root).unwrap().to_string()));
        assert!(b.encode_segment(root).is_ok());
    }
    // The reference worker opens and runs the bytes with this same identity.
    let (b, root) = graph("where", &[t(F32), t(F32), t(F32)], &t(F32));
    let bytes = b.encode_segment(root).unwrap();
    assert_eq!(
        mf_types::ObjectType::AIR_SEGMENT.id_of(&bytes).to_string(),
        "d235f82a921ce76737b0337b2329312dfd3c135a527a453a2c86836cd896998e"
    );
}

const BLOCK: Error = Error::Invalid(
    "only threefry2x32 keys have a registered block function, use a threefry2x32 key",
);
const SETTING: Error = Error::Invalid("SettingInvalid");

/// The inventory defines one block function. The other schemes have a form of
/// their key only.
#[test]
fn a_key_is_derived_by_the_registered_block_function() {
    let index = array(DType::U32, &[], true);
    for (scheme, expected) in [
        ("threefry2x32", Ok(())),
        ("rbg", Err(BLOCK)),
        ("unsafe_rbg", Err(BLOCK)),
    ] {
        let key = Type::Key(scheme.into(), 1);
        let one = std::slice::from_ref(&key);
        for (name, word, args, result) in [
            ("rng_split", 1, one, Type::Tuple(vec![key.clone()])),
            ("rng_split", 2, one, Type::Tuple(vec![key.clone(); 2])),
            ("fold_in", 0, &[key.clone(), index.clone()], key.clone()),
        ] {
            let mut b = AirBuilder::new();
            let args: Vec<_> = args
                .iter()
                .enumerate()
                .map(|(i, t)| b.op(Op::builtin("input", t.clone(), i as u32), &[]))
                .collect();
            let y = b.op(Op::builtin(name, result, word), &args);
            assert_eq!(b.validate(y), expected, "{name} {word} {scheme}");
        }
    }
}

/// A split without a child would use up its key for nothing.
#[test]
fn a_split_has_a_child() {
    let mut b = AirBuilder::new();
    let k = b.op(Op::builtin("input", key(), 0), &[]);
    let y = b.op(Op::builtin("rng_split", Type::Tuple(vec![]), 0), &[k]);
    assert_eq!(b.validate(y), Err(PORTS));
}

/// Every row of every accepted golden case gets a second word, one at a time.
#[test]
fn the_second_setting_word_is_an_instance_or_zero() {
    let (mut seen, mut wrong) = (BTreeSet::new(), BTreeSet::new());
    for text in CASES.split("\ncase ").skip(1) {
        let case = parse(text);
        if case.error.is_some() || outcome(&case).is_err() {
            continue;
        }
        let mut build = Build {
            b: AirBuilder::new(),
            case: &case,
            scalar: false,
            instances: 0,
            wrong: vec![],
        };
        let root = if case.regions.is_empty() {
            let y = build.single();
            build.b.region(&[], &[y])
        } else {
            build.region("main", &[])
        };
        // A param that its region does not read is no part of the design.
        let mut used = BTreeSet::from([root]);
        for (at, row) in build.b.rows().iter().enumerate().rev() {
            if used.contains(&at) {
                used.extend(&row.links)
            }
        }
        for at in used {
            let Kind::Op(op) = &build.b.rows()[at].kind else {
                continue;
            };
            let name = op.def.name.as_str();
            let instance = matches!(name, "call" | "scan");
            seen.insert(name.to_string());
            let words = [op.words[0], 7];
            let mut forms = vec![(words, if instance { Ok(()) } else { Err(SETTING) })];
            if instance {
                forms.push(([1, 7], Err(SETTING)));
                forms.push(([1, 0], Err(SETTING)));
            }
            for (words, expected) in forms {
                let mut b = AirBuilder::new();
                for (i, row) in build.b.rows().iter().enumerate() {
                    let (regions, args) = row.links.split_at(row.regions);
                    match &row.kind {
                        Kind::Region(params) => b.region(params, args),
                        Kind::Op(op) => {
                            let mut op = *op.clone();
                            if i == at {
                                op.words = words
                            }
                            b.apply(op, regions, args)
                        }
                    };
                }
                let actual = b.validate(root);
                if actual != expected {
                    wrong.insert(format!("{name} {words:?}: {actual:?}"));
                }
            }
        }
    }
    let known: BTreeSet<_> = names()
        .filter(|n| entry(n, 1).unwrap().reference)
        .map(String::from)
        .collect();
    assert_eq!(seen, known);
    let wrong: Vec<_> = wrong.into_iter().collect();
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

/// The six operations without a reference have no golden program. Each has a valid
/// row here, and then a setting word that its inventory line leaves at 0.
#[test]
fn a_described_operation_has_no_stray_setting_word() {
    let (f, token) = (Type::f32([]), Type::Token("log".into()));
    let mut seen = BTreeSet::new();
    for (name, args, result, effect) in [
        ("bitcast", vec![f.clone()], f.clone(), None),
        ("rng_bits", vec![key()], f.clone(), None),
        ("bernoulli", vec![key()], f.clone(), None),
        ("sample", vec![key(), f.clone()], f.clone(), None),
        (
            "emit",
            vec![token.clone(), f.clone()],
            token.clone(),
            Some("visible(log)"),
        ),
        (
            "fault",
            vec![token.clone(), f.clone()],
            token.clone(),
            Some("visible(log)"),
        ),
    ] {
        let row = entry(name, 1).unwrap();
        assert!(!row.reference && row.setting == "0", "{name}");
        seen.insert(name);
        for (words, expected) in [
            ([0, 0], Ok(())),
            ([0, 7], Err(SETTING)),
            ([7, 0], Err(SETTING)),
            ([0, u32::MAX], Err(SETTING)),
        ] {
            let mut b = AirBuilder::new();
            let inputs: Vec<_> = args
                .iter()
                .enumerate()
                .map(|(i, t)| b.op(Op::builtin("input", t.clone(), i as u32), &[]))
                .collect();
            let mut op = Op::new(row.definition.clone(), result.clone(), words);
            if let Some(effect) = effect {
                op.def.effect = effect.into()
            }
            if matches!(name, "rng_bits" | "bernoulli" | "sample") {
                op.control = Some(Control::Random { stream: "s".into() })
            }
            let y = b.op(op, &inputs);
            let root = b.region(&[], &[y]);
            assert_eq!(b.validate(root), expected, "{name} {words:?}");
        }
    }
    let known: BTreeSet<_> = names()
        .filter(|n| !entry(n, 1).unwrap().reference)
        .collect();
    assert_eq!(seen, known);
}

/// A named mechanism keeps its instance in the second word. The settings do not
/// depend on a changed policy field of the definition.
#[test]
fn a_mechanism_slot_keeps_its_instance() {
    let f = Type::f32([]);
    let admit = |op: Op| {
        let mut b = AirBuilder::new();
        let x = b.op(Op::builtin("input", f.clone(), 0), &[]);
        let y = b.op(op, &[x, x]);
        b.validate(y)
    };
    let mut slot = Op::builtin("add", f.clone(), 0);
    slot.words[1] = 7;
    assert_eq!(admit(slot.clone()), Err(SETTING));
    slot.role = Role::mechanism("part", InfoFlow::Tokenwise);
    assert_eq!(admit(slot), Ok(()));
    for words in [[7, 0], [0, 7]] {
        let mut op = Op::new(lookup("add", 1).unwrap().clone(), f.clone(), words);
        op.def.commutative_operands.clear();
        assert_eq!(admit(op), Err(SETTING), "{words:?}");
    }
}

/// The body of a scan without steps and the branch that is not chosen have the
/// same rules as every region. The reference has the same programs.
#[test]
fn a_region_that_never_runs_has_the_declared_types() {
    for (name, good, bad) in [
        (
            "scan",
            "scan zero word 0
in f64[] 0000000000000000
in f64[0]
out f64[] 0000000000000000
out f64[0]
region body
node c param 0 -> f64[]
node x param 1 -> f64[]
node y add 0 c x -> f64[]
return c y
region main
node c input 0 -> f64[]
node xs input 1 -> f64[0]
node d,ys scan 0 c xs -> f64[] f64[0] @body
return d ys
end",
            "node y lt 0 c x -> bool[]",
        ),
        (
            "cond",
            "cond untaken word 0
in bool[] 1
in f64[] 0000000000000000
out f64[] 0000000000000000
region yes
node x param 0 -> f64[]
return x
region no
node c param 0 -> f64[]
node y add 0 c c -> f64[]
return y
region main
node b input 0 -> bool[]
node x input 1 -> f64[]
node y cond 0 b x -> f64[] @yes @no
return y
end",
            "node y lt 0 c c -> bool[]",
        ),
    ] {
        let line = good.lines().find(|s| s.starts_with("node y add")).unwrap();
        for (text, accepted) in [(good.to_string(), true), (good.replace(line, bad), false)] {
            let case = parse(&text);
            let mut build = Build {
                b: AirBuilder::new(),
                case: &case,
                scalar: false,
                instances: 0,
                wrong: vec![],
            };
            let root = build.region("main", &[]);
            let actual = build.b.validate(root);
            assert_eq!(actual.is_ok(), accepted, "{name}: {actual:?}");
        }
    }
}
