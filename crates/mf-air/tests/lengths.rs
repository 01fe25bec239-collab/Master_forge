//! One run has one set of lengths. What the slots and the declared ranges of a design
//! say about them counts in every rule, and all rules have to hold together.
use mf_air::{learning::*, registry::lookup, *};

const EMPTY: Error = Error::Invalid("EmptyAxis");
const COUNT: Error = Error::Invalid("ElementCount");
const MOST: u32 = u32::MAX - 1;

fn v(name: &str) -> Dim {
    Dim::Var(name.into())
}
fn lit(n: u32) -> Dim {
    Dim::Lit(n)
}
fn add(a: Dim, b: Dim) -> Dim {
    Dim::Add(Box::new(a), Box::new(b))
}
/// The number less this size.
fn less(n: u32, d: Dim) -> Dim {
    add(lit(n), Dim::Scale(-1, Box::new(d)))
}
fn range(name: &str, min: u32, max: u32) -> BoundedDim {
    let name = name.into();
    BoundedDim { name, min, max }
}
fn area(a: BoundedDim, b: BoundedDim) -> Dim {
    Dim::Product(a, b)
}
fn f(dims: &[Dim]) -> Type {
    Type::f32(dims.to_vec())
}
fn weight(g: &mut AirBuilder, ty: Type, slot: u32) -> usize {
    g.op(Op::builtin("weight", ty, slot), &[])
}
fn new(g: &mut AirBuilder, name: &str, ty: Type, word: u32, args: &[usize]) -> usize {
    g.op(
        Op::new(lookup(name, 1).unwrap().clone(), ty, [word, 0]),
        args,
    )
}
/// Reads that give all sizes of a slot one value, and that declare the ranges.
fn known(g: &mut AirBuilder, slots: &[Vec<Dim>], ranges: &[BoundedDim]) -> Vec<usize> {
    let mut reads = vec![];
    for (sizes, slot) in slots.iter().zip(1000..) {
        // An empty array, so the size is all that it says.
        let types = sizes.iter().map(|d| f(&[lit(0), d.clone()]));
        types.for_each(|ty| reads.push(weight(g, ty, slot)))
    }
    for (one, slot) in ranges.iter().zip(2000..) {
        let ty = f(&[lit(0), area(one.clone(), range("one", 1, 1))]);
        reads.push(weight(g, ty, slot))
    }
    reads
}

/// Several operations each need an axis with an element. No length may be right for
/// all of them, although one is right for each.
#[test]
fn no_axis_is_empty_in_one_run() {
    let (t, u) = (|| v("T"), || v("U"));
    let rest = |n| less(n, add(t(), u()));
    let unread = Error::Invalid("return the terminal dependency of each mandatory effect");
    for (sizes, slots, ranges, expected) in [
        (vec![t(), less(2, t())], vec![], vec![], Ok(())),
        (vec![t(), less(1, t())], vec![], vec![], Err(EMPTY)),
        (vec![t(), less(1, u())], vec![], vec![], Ok(())),
        (
            vec![t(), less(1, u())],
            vec![vec![t(), u()]],
            vec![],
            Err(EMPTY),
        ),
        (
            vec![t(), u()],
            vec![vec![t(), less(1, u())]],
            vec![],
            Err(EMPTY),
        ),
        (
            vec![t(), u()],
            vec![vec![t(), less(2, u())]],
            vec![],
            Ok(()),
        ),
        (vec![t(), u(), rest(3)], vec![], vec![], Ok(())),
        (vec![t(), u(), rest(2)], vec![], vec![], Err(EMPTY)),
        // T is odd, and T / 2 is not zero.
        (
            vec![t().modulo(2).unwrap(), t().floor_div(2).unwrap()],
            vec![],
            vec![range("T", 0, 2)],
            Err(EMPTY),
        ),
        (
            vec![t().modulo(2).unwrap(), t().floor_div(2).unwrap()],
            vec![],
            vec![range("T", 0, 3)],
            Ok(()),
        ),
        // T U is one of them at most.
        (
            vec![area(range("T", 0, 1), range("U", 0, 1)), less(1, u())],
            vec![],
            vec![],
            Err(EMPTY),
        ),
    ] {
        for (op, place) in ["roll", "reduce_max", "both"]
            .into_iter()
            .flat_map(|op| ["yield", "region", "unread"].map(|place| (op, place)))
        {
            let mut g = AirBuilder::new();
            let mut yields = known(&mut g, &slots, &ranges);
            for (i, d) in sizes.iter().enumerate() {
                let ty = f(std::slice::from_ref(d));
                let roll = op == "roll" || op == "both" && i % 2 == 0;
                let apply = |g: &mut AirBuilder, x| match roll {
                    true => new(g, "roll", ty.clone(), 0, &[x]),
                    false => new(g, "reduce_max", f(&[]), 1, &[x]),
                };
                let x = weight(&mut g, ty.clone(), i as u32);
                yields.push(x);
                match place {
                    "yield" => yields.push(apply(&mut g, x)),
                    "unread" => drop(apply(&mut g, x)),
                    _ => {
                        let p = g.op(Op::builtin("param", ty.clone(), 0), &[]);
                        let y = apply(&mut g, p);
                        let body = g.region(std::slice::from_ref(&ty), &[y]);
                        let back = if roll { ty.clone() } else { f(&[]) };
                        yields.push(g.apply(Op::builtin("call", back, 0), &[body], &[x]))
                    }
                }
            }
            let root = g.region(&[], &yields);
            let case = format!("{sizes:?} {slots:?} {op} {place}");
            // Some length makes the axis empty, so the operation has to be read.
            let expected = match place {
                "unread" => Err(unread.clone()),
                _ => expected.clone(),
            };
            assert_eq!(g.validate(root), expected, "{case}");
        }
    }
}

/// An array has at most as many bytes as a number of 64 bits can say. Some length
/// has to allow that for all arrays of the design.
#[test]
fn every_array_has_a_possible_number_of_bytes() {
    let (t, u, w) = (|| v("T"), || v("U"), || v("W"));
    let three = |min| {
        ["T", "U", "W"]
            .map(|name| range(name, min, 1 << 24))
            .to_vec()
    };
    let large = Err(Error::Limit);
    for (arrays, slots, ranges, expected) in [
        // Eight lengths, and all of them are too large.
        (
            vec![vec![t(), lit(MOST)]],
            vec![],
            vec![range("T", MOST - 8, MOST)],
            large.clone(),
        ),
        (
            vec![vec![t(), lit(MOST)]],
            vec![],
            vec![range("T", 1, MOST)],
            Ok(()),
        ),
        (
            vec![vec![t(), lit(MOST)]],
            vec![vec![t(), lit(MOST)]],
            vec![],
            large.clone(),
        ),
        (
            vec![vec![t(), lit(MOST)]],
            vec![vec![t(), lit(7)]],
            vec![],
            Ok(()),
        ),
        (vec![vec![t(), lit(MOST)]], vec![], vec![], Ok(())),
        // Two and three open sizes.
        (
            vec![vec![t(), u()]],
            vec![],
            vec![range("T", 1 << 31, MOST), range("U", 1 << 31, MOST)],
            large.clone(),
        ),
        (
            vec![vec![t(), u()]],
            vec![],
            vec![range("T", (1 << 31) - 1, MOST), range("U", 1 << 31, MOST)],
            Ok(()),
        ),
        (
            vec![vec![t(), u(), w()]],
            vec![],
            three(1 << 21),
            large.clone(),
        ),
        (vec![vec![t(), u(), w()]], vec![], three(1 << 20), Ok(())),
        // T U is large if the sum is, unless one of them is small.
        (
            vec![vec![t(), u()]],
            vec![vec![add(t(), u()), Dim::Scale(1 << 32, Box::new(lit(1)))]],
            vec![range("T", 1 << 30, 3 << 30)],
            Ok(()),
        ),
        (
            vec![vec![t(), u(), lit(2)]],
            vec![vec![add(t(), u()), Dim::Scale(1 << 32, Box::new(lit(1)))]],
            vec![range("T", 1 << 30, 3 << 30)],
            large.clone(),
        ),
        // Each of the two arrays is possible, but not both.
        (
            vec![vec![t(), lit(1 << 31)], vec![u(), lit(1 << 31)]],
            vec![vec![add(t(), u()), lit(MOST)]],
            vec![],
            Ok(()),
        ),
        (
            vec![vec![t(), lit(1 << 31)], vec![u(), lit(1 << 31)]],
            vec![vec![add(t(), u()), lit(u32::MAX)]],
            vec![],
            large.clone(),
        ),
        // Nothing is as large as an array without elements.
        (
            vec![vec![t(), less(1, t()), lit(MOST), lit(MOST), lit(MOST)]],
            vec![],
            vec![],
            Ok(()),
        ),
        (
            vec![vec![t(), lit(MOST), lit(MOST)]],
            vec![],
            vec![range("T", 0, 5)],
            Ok(()),
        ),
        (
            vec![vec![t(), lit(MOST), lit(MOST)]],
            vec![],
            vec![range("T", 1, 5)],
            large.clone(),
        ),
    ] {
        for place in ["yield", "unread", "tuple", "param", "scan"] {
            let mut g = AirBuilder::new();
            let mut yields = known(&mut g, &slots, &ranges);
            for (dims, slot) in arrays.iter().zip(0..) {
                let ty = f(dims);
                match place {
                    "yield" => yields.push(weight(&mut g, ty, slot)),
                    "unread" => {
                        // It reads a row of the design.
                        let n = g.op(Op::builtin("const", f(&[lit(1)]), 0), &[]);
                        yields.push(n);
                        let x = weight(&mut g, ty.clone(), slot);
                        let pair = Type::Tuple(vec![f(&[lit(1)]), ty]);
                        g.op(Op::builtin("tuple", pair, 0), &[n, x]);
                    }
                    "tuple" => {
                        let pair = Type::Tuple(vec![f(&[]), Type::Tuple(vec![ty])]);
                        yields.push(g.op(Op::builtin("input", pair, slot), &[]))
                    }
                    "param" => {
                        let x = weight(&mut g, ty.clone(), slot);
                        let p = g.op(Op::builtin("const", f(&[]), 0), &[]);
                        let body = g.region(&[ty], &[p]);
                        yields.push(g.apply(Op::builtin("call", f(&[]), 0), &[body], &[x]))
                    }
                    // An array without elements, but its items have some.
                    _ => {
                        let mut all = vec![lit(0)];
                        all.extend(dims.clone());
                        let x = weight(&mut g, f(&all), slot);
                        let start = g.op(Op::builtin("const", f(&[]), 0), &[]);
                        let carry = g.op(Op::builtin("param", f(&[]), 0), &[]);
                        let body = g.region(&[f(&[]), ty], &[carry, carry]);
                        let out = Type::Tuple(vec![f(&[]), f(&[lit(0)])]);
                        let mut op = Op::builtin("scan", out, 0);
                        op.control = Some(Control::Scan {
                            steps: lit(0),
                            axis: 0,
                            carry: 1,
                            reverse: false,
                        });
                        yields.push(g.apply(op, &[body], &[start, x]))
                    }
                }
            }
            let root = g.region(&[], &yields);
            let case = format!("{arrays:?} {slots:?} {ranges:?} {place}");
            assert_eq!(g.validate(root), expected, "{case}");
        }
    }
}

/// An old format uses this number for something else, so no result has this size.
#[test]
fn a_size_may_be_another_one_than_the_marker() {
    let marker = Error::Invalid("use the legacy marker only at aggregate ports");
    let t = || v("T");
    for (sizes, slots, min, expected) in [
        (vec![t()], vec![], u32::MAX, Err(marker.clone())),
        (vec![t()], vec![], MOST, Ok(())),
        // Either the one or the other has it.
        (
            vec![t(), add(t(), lit(1))],
            vec![],
            MOST,
            Err(marker.clone()),
        ),
        (
            vec![t(), v("U")],
            vec![vec![
                add(t(), v("U")),
                Dim::Scale(2, Box::new(lit(u32::MAX))),
            ]],
            0,
            Err(marker.clone()),
        ),
        (vec![t()], vec![vec![t(), lit(u32::MAX)]], 0, Err(marker)),
    ] {
        let mut g = AirBuilder::new();
        let mut yields = known(&mut g, &slots, &[range("T", min, u32::MAX)]);
        for (d, slot) in sizes.iter().zip(0..) {
            yields.push(weight(&mut g, f(std::slice::from_ref(d)), slot))
        }
        let root = g.region(&[], &yields);
        assert_eq!(g.validate(root), expected, "{sizes:?} {slots:?} {min}");
    }
}

/// All conditions of a design hold for one set of lengths, also the ones of another
/// kind.
#[test]
fn an_axis_and_a_number_of_bytes_need_one_length() {
    for (min, max, expected) in [
        (0, 0, Err(EMPTY)),
        (0, 1, Err(Error::Limit)),
        (0, MOST, Err(Error::Limit)),
    ] {
        for rolled in [false, true] {
            let mut g = AirBuilder::new();
            let mut yields = known(&mut g, &[], &[range("T", min, max)]);
            // Only an empty array is possible here.
            yields.push(weight(&mut g, f(&[v("T"), lit(MOST), lit(MOST)]), 0));
            if rolled {
                let ty = f(&[v("T")]);
                let x = weight(&mut g, ty.clone(), 1);
                yields.push(new(&mut g, "roll", ty, 0, &[x]))
            }
            let root = g.region(&[], &yields);
            let expected = if rolled { expected.clone() } else { Ok(()) };
            assert_eq!(g.validate(root), expected, "{min} {max} {rolled}");
        }
    }
}

/// Any number of lengths with a finite range may be multiplied, also in quotients and
/// remainders. A length without one may not.
#[test]
fn a_product_needs_finite_ranges() {
    let (t, u, w) = (|| v("T"), || v("U"), || v("W"));
    let next = |d: Dim| add(d, lit(1));
    let (half, odd) = (
        |d: Dim| d.floor_div(2).unwrap(),
        |d: Dim| d.modulo(2).unwrap(),
    );
    let of = |a, b| area(range(a, 0, 3), range(b, 0, 3));
    let all = || ["T", "U", "W"].map(|name| range(name, 0, 3)).to_vec();
    let tied = || vec![vec![u(), t()], vec![w(), next(t())]];
    for (from, to, slots, ranges, expected) in [
        // (T + 1) U W = (T U + U) W
        (
            vec![next(t()), of("U", "W")],
            vec![add(of("T", "U"), u()), w()],
            vec![],
            all(),
            Ok(()),
        ),
        (
            vec![next(t()), of("U", "W")],
            vec![add(of("T", "U"), w()), w()],
            vec![],
            all(),
            Err(COUNT),
        ),
        // (T + 1) (U + 1) (W + 1) T
        (
            vec![next(t()), next(u()), next(w()), t()],
            vec![
                add(of("T", "T"), t()),
                add(add(of("U", "W"), u()), next(w())),
            ],
            vec![],
            all(),
            Ok(()),
        ),
        // A half and a remainder are zero or one.
        (
            vec![half(t()), half(t()), half(t())],
            vec![half(t())],
            vec![],
            all(),
            Ok(()),
        ),
        (
            vec![odd(t()), odd(t()), odd(u())],
            vec![odd(u()), odd(t())],
            vec![],
            all(),
            Ok(()),
        ),
        (
            vec![odd(t()), half(t())],
            vec![half(next(t())), odd(t()), odd(t())],
            vec![],
            all(),
            Err(COUNT),
        ),
        // T = 2 (T / 2) + T % 2
        (
            vec![
                next(u()),
                w(),
                add(Dim::Scale(2, Box::new(half(t()))), odd(t())),
            ],
            vec![add(of("T", "U"), t()), w()],
            vec![],
            all(),
            Ok(()),
        ),
        // Without a range, also if the equality holds for each length.
        (
            vec![odd(t()), odd(t())],
            vec![odd(t())],
            vec![],
            vec![],
            Err(COUNT),
        ),
        (
            vec![t(), odd(t()), odd(t())],
            vec![odd(t()), t()],
            vec![],
            vec![],
            Err(COUNT),
        ),
        // The same factors on both sides are no product to compare.
        (
            vec![t(), odd(u()), w()],
            vec![w(), t(), odd(u())],
            vec![],
            vec![],
            Ok(()),
        ),
        // U and W are finite because T is.
        (
            vec![u(), odd(w()), odd(w())],
            vec![t(), odd(next(t()))],
            tied(),
            vec![range("T", 0, 3)],
            Ok(()),
        ),
        (
            vec![u(), odd(w()), odd(w())],
            vec![t(), odd(next(t()))],
            tied(),
            vec![],
            Err(COUNT),
        ),
    ] {
        for back in [false, true] {
            let (from, to) = if back { (&to, &from) } else { (&from, &to) };
            let mut g = AirBuilder::new();
            let mut yields = known(&mut g, &slots, &ranges);
            let x = weight(&mut g, f(from), 0);
            yields.push(new(&mut g, "reshape", f(to), 0, &[x]));
            let root = g.region(&[], &yields);
            assert_eq!(g.validate(root), expected, "{from:?} {to:?} {ranges:?}");
        }
    }
}

/// The parts of a design: two weights that may share a slot, and a value that is read.
type Port<'a> = &'a dyn Fn(&mut AirBuilder) -> usize;

/// An edit compares its ports as a design compares its types: with what the slots of
/// the old and of the finished design say about the sizes.
#[test]
fn an_edit_knows_the_same_sizes_as_the_design() {
    let (one, two) = (|| f(&[v("T")]), || f(&[lit(2)]));
    // A value that also reads a slot in another way, or not.
    let read = |ty: Type, other: Type, slot: u32| {
        move |g: &mut AirBuilder| {
            let x = weight(g, ty.clone(), slot);
            let y = weight(g, other.clone(), slot);
            let pair = Type::Tuple(vec![ty.clone(), other.clone()]);
            let pair = g.op(Op::builtin("tuple", pair, 0), &[x, y]);
            g.op(Op::builtin("proj", ty.clone(), 0), &[pair])
        }
    };
    let plain = |ty: Type| move |g: &mut AirBuilder| weight(g, ty.clone(), 5);
    let boundary = Err(Error::Invalid("match the replacement port type and role"));
    for (tie, old, new, expected) in [
        // The rows that stay say that T is two.
        (true, &plain(one()) as Port, &plain(two()) as Port, Ok(())),
        (true, &plain(two()), &plain(one()), Ok(())),
        (true, &plain(one()), &plain(f(&[lit(3)])), boundary.clone()),
        (false, &plain(one()), &plain(two()), boundary.clone()),
        (false, &plain(two()), &plain(one()), boundary.clone()),
        // Only the old part says so, or only the new one.
        (false, &read(one(), two(), 6), &plain(two()), Ok(())),
        (false, &plain(two()), &read(one(), two(), 6), Ok(())),
        (
            false,
            &plain(two()),
            &read(one(), f(&[lit(3)]), 6),
            boundary,
        ),
    ] {
        for place in ["yield", "square", "region"] {
            // The edited part is a value, or a region that a call with this type runs.
            let design = |g: &mut AirBuilder, part: Port, back: Option<Type>| {
                let other = if tie { one() } else { two() };
                let mut ids = vec![weight(g, other, 1), weight(g, two(), 1)];
                let at = part(g);
                let Kind::Op(op) = &g.rows()[at].kind else {
                    unreachable!()
                };
                let ty = op.ty.clone();
                let (part, id) = match place {
                    "yield" => (at, at),
                    "square" => {
                        let y = g.op(Op::builtin("square", ty.clone(), 0), &[at]);
                        (y, y)
                    }
                    _ => {
                        let body = g.region(&[], &[at]);
                        let back = back.unwrap_or(ty.clone());
                        (body, g.apply(Op::builtin("call", back, 0), &[body], &[]))
                    }
                };
                ids.push(id);
                (g.region(&[], &ids), part, ty)
            };
            let mut g = AirBuilder::new();
            let (root, _, ty) = design(&mut g, old, None);
            let mut arena = Arena::default();
            let id = arena.intern(&g, root).unwrap();
            let mut finished = AirBuilder::new();
            let (root, part, _) = design(&mut finished, new, Some(ty));
            let path: &[usize] = if place == "region" { &[2, 0] } else { &[2] };
            let edited = arena.replace(id, path, (&finished, part));
            let case = format!("{tie} {place} {expected:?}");
            if let Ok(next) = edited {
                assert_eq!(arena.se_root(next), finished.ordered(root), "{case}");
            }
            // The call around a region keeps its type. So the finished design has no
            // such mistake, or it is refused for that.
            let expected = match place {
                "region" => finished.validate(root),
                _ => expected.clone(),
            };
            assert_eq!(edited.map(drop), expected, "{case}");
        }
    }
}

/// The old part and the new one both have the size of a row that stays, whatever each
/// of the three is written as.
#[test]
fn an_edit_may_name_a_size_as_a_row_that_stays() {
    let boundary = Error::Invalid("match the replacement port type and role");
    let sizes = [
        v("T"),
        v("U"),
        v("V"),
        add(v("W"), lit(1)),
        v("X").modulo(3).unwrap(),
        Dim::Scale(2, Box::new(v("Y"))),
        area(range("R", 1, 4), range("one", 1, 1)),
        lit(2),
    ];
    for old in &sizes {
        for new in &sizes {
            for stays in &sizes {
                if old == new || old == stays || new == stays {
                    continue;
                }
                for tied in [true, false] {
                    // Without the slot of the part, the row that stays says nothing.
                    let design = |size: &Dim| {
                        let mut g = AirBuilder::new();
                        let row = weight(
                            &mut g,
                            Type::f32(vec![stays.clone()]),
                            if tied { 1 } else { 2 },
                        );
                        let part = weight(&mut g, Type::f32(vec![size.clone()]), 1);
                        let root = g.region(&[], &[row, part]);
                        (g, root, part)
                    };
                    let (g, root, _) = design(old);
                    let mut arena = Arena::default();
                    let id = arena.intern(&g, root).unwrap();
                    let (g, root, part) = design(new);
                    assert_eq!(g.validate(root), Ok(()));
                    let edited = arena.replace(id, &[1], (&g, part));
                    let case = format!("{old:?} {new:?} {stays:?} {tied}");
                    match edited {
                        Ok(next) if tied => {
                            assert_eq!(arena.se_root(next), g.ordered(root), "{case}")
                        }
                        other => assert_eq!(
                            (other.map(drop), tied),
                            (Err(boundary.clone()), false),
                            "{case}"
                        ),
                    }
                }
            }
        }
    }
}

/// The parts of a learning record compare their types in the same way: a signal with
/// its site, two reads of one slot, and the ports of the objective and of a rule.
#[test]
fn a_learning_record_knows_the_same_sizes_as_its_model() {
    let (one, two) = (|| f(&[v("T")]), || f(&[lit(2)]));
    let ports = Error::Invalid("match the ordered learning ports");
    let slots =
        "an input or weight slot holds one value, read it with one type or use another slot";
    // Which part names the size in the other way.
    for (part, wrong) in [
        ("nothing", None),
        ("signal", Some(ports.clone())),
        ("read", None),
        ("objective", Some(ports.clone())),
        ("rule parameter", Some(ports.clone())),
        ("rule signal", Some(ports.clone())),
        ("rule result", Some(ports.clone())),
        ("rule context", Some(ports)),
    ] {
        for size in [Some(2), Some(3), None] {
            let ty = |name: &str| if name == part { two() } else { one() };
            let weight = |g: &mut AirBuilder, ty: Type, slot: u32| {
                let mut op = Op::builtin("weight", ty, slot);
                op.role = Role::Parameter { slot, instance: 0 };
                g.op(op, &[])
            };
            let mut model = AirBuilder::new();
            let mut yields = vec![weight(&mut model, one(), 1)];
            if let Some(n) = size {
                yields.push(weight(&mut model, one(), 1000));
                yields.push(weight(&mut model, f(&[lit(n)]), 1000))
            }
            let x = yields[0];
            if part == "read" {
                yields.push(weight(&mut model, two(), 1))
            }
            let root = model.region(&[], &yields);
            let mut objective = AirBuilder::new();
            let mut params: Vec<_> = yields
                .iter()
                .map(|&i| match &model.rows()[i].kind {
                    Kind::Op(op) => op.ty.clone(),
                    _ => unreachable!(),
                })
                .collect();
            params[0] = ty("objective");
            let mut loss = Op::builtin("const", f(&[]), 0);
            loss.role = Role::Objective;
            let loss = objective.op(loss, &[]);
            let end = objective.region(&params, &[loss]);
            let mut rule = AirBuilder::new();
            let params = ["rule parameter", "rule signal", "rule context"].map(ty);
            // The result of the given type, whatever the parameter has.
            let next = rule.op(Op::builtin("const", ty("rule result"), 0), &[]);
            let context = rule.op(Op::builtin("param", params[2].clone(), 2), &[]);
            let back = [next, context];
            let step = rule.region(&params, &back);
            let (signal, context) = (ty("signal"), one());
            let mut parts = vec![((1, 0), Group::Local)];
            let tied = size.iter().map(|_| ((1000, 0), Group::Frozen));
            parts.extend(tied);
            let record = Learning {
                model: Body {
                    graph: &model,
                    root,
                },
                objective: Some(Body {
                    graph: &objective,
                    root: end,
                }),
                signals: vec![Signal {
                    mode: Mode::Local,
                    site: x,
                    port: 0,
                    ty: &signal,
                }],
                parts,
                contexts: vec![Context {
                    name: "m",
                    scope: Scope::Rule,
                    ty: &context,
                }],
                updates: vec![Update {
                    body: Body {
                        graph: &rule,
                        root: step,
                    },
                    signals: vec![0],
                    writes: vec![0],
                    contexts: vec![0],
                    after: None,
                }],
            };
            let expected = match (&wrong, size) {
                // The model itself has this mistake.
                _ if part == "read" && size == Some(3) => Err(Error::Invalid(slots)),
                // The two reads themselves say that they are the same.
                (Some(_), Some(2)) | (None, _) => Ok(()),
                (Some(wrong), _) => Err(wrong.clone()),
            };
            assert_eq!(record.check().map(drop), expected, "{part} {size:?}");
        }
    }
}
