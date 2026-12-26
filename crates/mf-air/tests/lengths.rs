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

/// A length that a slot makes finite is so every time it is asked for, whatever
/// the size and the slots before it look like.
#[test]
fn a_finite_length_stays_finite() {
    let bit = |d: Dim| d.floor_div(2).unwrap().modulo(2).unwrap();
    let w = || range("W", 1, 3);
    let twice = |d: Dim| Dim::Scale(2, Box::new(d));
    let both = |d: Dim| add(d.clone(), d);
    for (slots, size) in [
        (vec![vec![v("T"), twice(v("U"))]], v("T")),
        (vec![vec![v("T"), both(v("U"))]], v("T")),
        (vec![vec![v("T"), add(v("U"), twice(v("U")))]], v("T")),
        // The same through one more slot, and with the length read twice.
        (
            vec![
                vec![v("A"), both(v("T"))],
                vec![v("T"), add(v("U"), both(v("U")))],
            ],
            v("A"),
        ),
        // Two lengths that name each other as well.
        (
            vec![vec![v("T"), v("A"), both(v("U"))], vec![v("A"), v("T")]],
            v("A"),
        ),
    ] {
        for tied in [true, false] {
            let mut slots = slots.clone();
            if tied {
                slots.push(vec![v("U"), area(w(), range("one", 1, 1))])
            }
            let mut g = AirBuilder::new();
            let d = bit(size.clone());
            let mut ids = known(&mut g, &slots, &[w()]);
            let x = weight(&mut g, f(&[d.clone(), d.clone()]), 1);
            ids.push(new(&mut g, "reshape", Type::f32(vec![d]), 0, &[x]));
            let root = g.region(&[], &ids);
            // Without the slot of U nothing gives the lengths a range.
            let expected = if tied { Ok(()) } else { Err(COUNT) };
            assert_eq!(g.validate(root), expected, "{slots:?}");
        }
    }
}

/// What one design says about a length counts in the other one only if a row or a
/// port that both have names it.
#[test]
fn a_length_of_one_design_decides_nothing_in_another() {
    let boundary = Err(Error::Invalid("match the replacement port type and role"));
    let (t, two, three) = (|| v("T"), || lit(2), || lit(3));
    // The size of the part and a size that its own slot makes the same as T.
    for (old, new, stays, expected) in [
        ((two(), Some(two())), (three(), Some(three())), false, false),
        ((two(), Some(two())), (three(), Some(three())), true, false),
        ((two(), Some(two())), (two(), Some(two())), true, true),
        ((two(), Some(two())), (two(), Some(three())), false, true),
        // The row that stays would have two sizes.
        ((two(), Some(two())), (two(), Some(three())), true, false),
        ((t(), Some(two())), (t(), Some(three())), false, false),
        ((t(), Some(two())), (t(), Some(two())), false, true),
        ((t(), None), (t(), Some(three())), false, true),
        ((t(), None), (t(), None), false, true),
        // The number in one of them, the name in the other one.
        ((t(), Some(two())), (two(), None), false, true),
        ((two(), None), (t(), Some(two())), false, true),
        ((two(), Some(two())), (t(), None), false, false),
        ((two(), Some(two())), (t(), None), true, true),
    ] {
        for ranged in [false, true] {
            let part = |g: &mut AirBuilder, (size, pin): &(Dim, Option<Dim>)| {
                let ty = f(std::slice::from_ref(size));
                let mut ids = vec![weight(g, ty.clone(), 1)];
                match pin {
                    Some(Dim::Lit(n)) if ranged => {
                        ids.extend(known(g, &[], &[range("T", *n, *n)]));
                    }
                    Some(n) => ids.extend(known(g, &[vec![t(), n.clone()]], &[])),
                    None => (),
                }
                let types = ids.iter().map(|&i| match &g.rows()[i].kind {
                    Kind::Op(op) => op.ty.clone(),
                    _ => unreachable!(),
                });
                let all = Type::Tuple(types.collect());
                let all = g.op(Op::builtin("tuple", all, 0), &ids);
                g.op(Op::builtin("proj", ty, 0), &[all])
            };
            let design = |side: &(Dim, Option<Dim>)| {
                let mut g = AirBuilder::new();
                let mut ids = vec![];
                if stays {
                    ids.push(weight(&mut g, f(&[t()]), 2))
                }
                let at = part(&mut g, side);
                ids.push(at);
                (g.region(&[], &ids), at, g)
            };
            let (root, _, g) = design(&old);
            let mut arena = Arena::default();
            let id = arena.intern(&g, root).unwrap();
            let (root, at, g) = design(&new);
            assert_eq!(g.validate(root), Ok(()));
            let edited = arena.replace(id, &[usize::from(stays)], (&g, at));
            let case = format!("{old:?} {new:?} {stays} {ranged}");
            if let Ok(next) = edited {
                assert_eq!(arena.se_root(next), g.ordered(root), "{case}");
            }
            let expected = if expected { Ok(()) } else { boundary.clone() };
            assert_eq!(edited.map(drop), expected, "{case}");
        }
    }
}

/// The same for the model, the objective and the rule of a learning record. A port
/// joins them, and one run has to fit all of them.
#[test]
fn a_length_of_one_part_of_a_record_decides_nothing_in_another() {
    let (t, two, three) = (|| v("T"), || lit(2), || lit(3));
    let ports = Err(Error::Invalid("match the ordered learning ports"));
    for (model, objective, rule, expected) in [
        ((two(), 2), (three(), 3), (two(), 0), false),
        ((two(), 2), (two(), 3), (two(), 3), true),
        ((t(), 2), (t(), 3), (t(), 0), false),
        ((t(), 2), (t(), 0), (t(), 3), false),
        ((t(), 2), (t(), 2), (t(), 2), true),
        ((t(), 2), (two(), 3), (two(), 0), true),
        ((t(), 0), (t(), 0), (t(), 3), true),
        // Each of them fits the model, but no length fits both.
        ((t(), 0), (t(), 2), (t(), 3), false),
        ((two(), 2), (two(), 0), (three(), 3), false),
        ((two(), 2), (t(), 0), (two(), 0), false),
        ((two(), 0), (t(), 2), (t(), 2), true),
    ] {
        // A number of the slot or of the range of T, if it is not zero.
        let pin = |g: &mut AirBuilder, n: u32| {
            let size = area(range("T", n, n), range("one", 1, 1));
            let ty = f(&[lit(0), size]);
            (n > 0).then(|| g.op(Op::builtin("const", ty, 0), &[]))
        };
        let mut g = AirBuilder::new();
        let ty = f(std::slice::from_ref(&model.0));
        let mut op = Op::builtin("weight", ty.clone(), 1);
        op.role = Role::Parameter {
            slot: 1,
            instance: 0,
        };
        let x = g.op(op, &[]);
        let ids: Vec<_> = [x].into_iter().chain(pin(&mut g, model.1)).collect();
        let root = g.region(&[], &ids);
        let given: Vec<_> = ids[1..]
            .iter()
            .map(|_| f(&[lit(0), lit(model.1)]))
            .collect();
        let mut o = AirBuilder::new();
        let mut loss = Op::builtin("const", f(&[]), 0);
        loss.role = Role::Objective;
        let loss = o.op(loss, &[]);
        let ids: Vec<_> = [loss].into_iter().chain(pin(&mut o, objective.1)).collect();
        let mut params = vec![f(std::slice::from_ref(&objective.0))];
        params.extend(given);
        let end = o.region(&params, &ids);
        let mut r = AirBuilder::new();
        let to = f(std::slice::from_ref(&rule.0));
        // The size of the result is the one of a tuple that names the range as well.
        let mut next = r.op(Op::builtin("const", to.clone(), 0), &[]);
        if let Some(more) = pin(&mut r, rule.1) {
            let Kind::Op(op) = &r.rows()[more].kind else {
                unreachable!()
            };
            let both = Type::Tuple(vec![to.clone(), op.ty.clone()]);
            let both = r.op(Op::builtin("tuple", both, 0), &[next, more]);
            next = r.op(Op::builtin("proj", to.clone(), 0), &[both]);
        }
        let step = r.region(&[to.clone(), to], &[next]);
        let record = Learning {
            model: Body { graph: &g, root },
            objective: Some(Body {
                graph: &o,
                root: end,
            }),
            signals: vec![Signal {
                mode: Mode::Local,
                site: x,
                port: 0,
                ty: &ty,
            }],
            parts: vec![((1, 0), Group::Local)],
            contexts: vec![],
            updates: vec![Update {
                body: Body {
                    graph: &r,
                    root: step,
                },
                signals: vec![0],
                writes: vec![0],
                contexts: vec![],
                after: None,
            }],
        };
        let expected = if expected { Ok(()) } else { ports.clone() };
        let case = format!("{model:?} {objective:?} {rule:?}");
        assert_eq!(record.check().map(drop), expected, "{case}");
    }
}

/// A chain of slots has as many lengths as its first name, and that is a finite
/// question, also if the products of its last sizes are too large for the rules.
#[test]
fn a_long_chain_of_slots_has_few_lengths() {
    let half = |d: Dim| d.floor_div(2).unwrap();
    let bit = |d: Dim| half(d).modulo(2).unwrap();
    let more = |d: Dim| add(d.clone(), half(d));
    let thrice = |d: Dim| add(d.clone(), add(d.clone(), d));
    let steps = |all: &[(&str, Dim)]| -> Vec<Vec<Dim>> {
        let sets = all.iter().map(|(name, d)| vec![v(name), d.clone()]);
        sets.collect()
    };
    let long = steps(&[
        ("U", more(v("W"))),
        ("T", more(v("U"))),
        ("A", more(v("T"))),
        ("B", Dim::Scale(2, Box::new(v("A")))),
    ]);
    let wide = steps(&[("U", add(v("W"), v("W"))), ("B", thrice(v("W")))]);
    let (b, u, w) = (|| bit(v("B")), || bit(v("U")), || bit(v("W")));
    let t = || bit(v("T"));
    for (slots, first, from, to, expected) in [
        (&wide, 1, vec![u(), b(), u()], vec![u(), b()], Ok(())),
        (&wide, 1, vec![u(), b(), u()], vec![b(), b()], Err(COUNT)),
        (&long, 0, vec![w(), b()], vec![b(), t(), lit(1)], Ok(())),
        (&long, 0, vec![w(), b()], vec![b(), u(), lit(1)], Err(COUNT)),
    ] {
        // The order of the slots does not count.
        for turned in [false, true] {
            let mut slots = slots.clone();
            if turned {
                slots.reverse()
            }
            let mut g = AirBuilder::new();
            let mut ids = known(&mut g, &slots, &[range("W", first, first + 3)]);
            let x = weight(&mut g, f(&from), 1);
            ids.push(new(&mut g, "reshape", f(&to), 0, &[x]));
            let root = g.region(&[], &ids);
            assert_eq!(g.validate(root), expected, "{from:?} {to:?} {turned}");
        }
    }
}

/// A model may write the type of one weight in several ways. A rule may use the
/// names of each of them, whatever the order of the rows is.
#[test]
fn a_rule_may_name_a_weight_as_any_row_of_the_model() {
    let ports = Err(Error::Invalid("match the ordered learning ports"));
    for names in [["T", "U"], ["U", "T"]] {
        for (rule, expected) in [("T", Ok(())), ("U", Ok(())), ("V", ports.clone())] {
            let mut g = AirBuilder::new();
            let rows = names.map(|name| {
                let mut op = Op::builtin("weight", f(&[v(name)]), 1);
                op.role = Role::Parameter {
                    slot: 1,
                    instance: 0,
                };
                g.op(op, &[])
            });
            let root = g.region(&[], &rows);
            let mut r = AirBuilder::new();
            let to = f(&[v(rule)]);
            let next = r.op(Op::builtin("param", to.clone(), 0), &[]);
            let step = r.region(&[to.clone(), to], &[next]);
            let ty = f(&[v(names[0])]);
            let record = Learning {
                model: Body { graph: &g, root },
                objective: None,
                signals: vec![Signal {
                    mode: Mode::Local,
                    site: rows[0],
                    port: 0,
                    ty: &ty,
                }],
                parts: vec![((1, 0), Group::Local)],
                contexts: vec![],
                updates: vec![Update {
                    body: Body {
                        graph: &r,
                        root: step,
                    },
                    signals: vec![0],
                    writes: vec![0],
                    contexts: vec![],
                    after: None,
                }],
            };
            assert_eq!(record.check().map(drop), expected, "{names:?} {rule}");
        }
    }
}

/// What a design says about the length T.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Says {
    Nothing,
    /// A slot gives it this value.
    Is(u32),
    /// It is an axis that needs an element.
    Roll,
    /// It is the size of a plain array, so it is not the reserved marker.
    Plain,
    /// The bytes of an array fit only if it is zero.
    Bytes,
}
impl Says {
    fn rows(self, g: &mut AirBuilder, slots: bool) -> Vec<usize> {
        let name = if slots { "weight" } else { "const" };
        let mut array = |dims: &[Dim]| g.op(Op::builtin(name, f(dims), 77), &[]);
        match self {
            Says::Nothing => vec![],
            Says::Is(n) if slots => known(g, &[vec![v("T"), lit(n)]], &[]),
            // A rule has no slots, but its ranges say the same.
            Says::Is(n) => vec![array(&[lit(0), area(range("T", n, n), range("one", 1, 1))])],
            Says::Plain => vec![array(&[v("T")])],
            Says::Bytes => vec![array(&[v("T"), lit(MOST), lit(MOST)])],
            Says::Roll => {
                let x = array(&[lit(1), v("T")]);
                vec![new(g, "roll", f(&[lit(1), v("T")]), 1, &[x])]
            }
        }
    }
    /// The value of this port type beside these rows.
    fn part(self, g: &mut AirBuilder, ty: &Type, slots: bool) -> usize {
        let name = if slots { "weight" } else { "const" };
        let mut ids = vec![g.op(Op::builtin(name, ty.clone(), 1), &[])];
        ids.extend(self.rows(g, slots));
        let types = ids.iter().map(|&i| match &g.rows()[i].kind {
            Kind::Op(op) => op.ty.clone(),
            _ => unreachable!(),
        });
        let all = Type::Tuple(types.collect());
        let all = g.op(Op::builtin("tuple", all, 0), &ids);
        g.op(Op::builtin("proj", ty.clone(), 0), &[all])
    }
}
/// An edit of one part, beside a row of this type that stays.
fn edited(stays: &Type, old: (&Type, Says), new: (&Type, Says)) -> Result<(), Error> {
    let design = |(ty, says): (&Type, Says)| {
        let mut g = AirBuilder::new();
        let row = weight(&mut g, stays.clone(), 2);
        let at = says.part(&mut g, ty, true);
        (g.region(&[], &[row, at]), at, g)
    };
    let (root, _, g) = design(old);
    let mut arena = Arena::default();
    let id = arena.intern(&g, root).unwrap();
    let (root, at, g) = design(new);
    assert_eq!(g.validate(root), Ok(()));
    let next = arena.replace(id, &[1], (&g, at))?;
    assert_eq!(arena.se_root(next), g.ordered(root));
    Ok(())
}
/// A record of a model with one weight, an objective and a rule.
fn recorded(parts: [(&Type, Says); 3]) -> Result<(), Error> {
    let [(ty, model), (param, objective), (to, rule)] = parts;
    let mut g = AirBuilder::new();
    let mut op = Op::builtin("weight", ty.clone(), 1);
    op.role = Role::Parameter {
        slot: 1,
        instance: 0,
    };
    let x = g.op(op, &[]);
    // The rows of the model are no parameters, so they are constants.
    let rows = model.rows(&mut g, false);
    let types = |g: &AirBuilder, ids: &[usize]| -> Vec<Type> {
        let types = ids.iter().map(|&i| match &g.rows()[i].kind {
            Kind::Op(op) => op.ty.clone(),
            _ => unreachable!(),
        });
        types.collect()
    };
    let ids = [vec![x], rows].concat();
    let all = Type::Tuple(types(&g, &ids));
    let all = g.op(Op::builtin("tuple", all, 0), &ids);
    let y = g.op(Op::builtin("proj", ty.clone(), 0), &[all]);
    let root = g.region(&[], &[y]);
    let mut o = AirBuilder::new();
    let mut loss = Op::builtin("const", f(&[]), 0);
    loss.role = Role::Objective;
    let loss = o.op(loss, &[]);
    let ids = [vec![loss], objective.rows(&mut o, false)].concat();
    let end = o.region(std::slice::from_ref(param), &ids);
    let mut r = AirBuilder::new();
    let next = rule.part(&mut r, to, false);
    let step = r.region(&[to.clone(), to.clone()], &[next]);
    for (graph, root) in [(&g, root), (&o, end), (&r, step)] {
        assert_eq!(graph.validate(root), Ok(()));
    }
    let record = Learning {
        model: Body { graph: &g, root },
        objective: Some(Body {
            graph: &o,
            root: end,
        }),
        signals: vec![Signal {
            mode: Mode::Local,
            site: x,
            port: 0,
            ty,
        }],
        parts: vec![((1, 0), Group::Local)],
        contexts: vec![],
        updates: vec![Update {
            body: Body {
                graph: &r,
                root: step,
            },
            signals: vec![0],
            writes: vec![0],
            contexts: vec![],
            after: None,
        }],
    };
    record.check().map(drop)
}

/// One run has to meet all conditions of two designs that are joined: the axes that
/// need an element, the reserved marker and the bytes of each array as well.
#[test]
fn designs_that_are_joined_meet_all_conditions_together() {
    let boundary = Error::Invalid("match the replacement port type and role");
    let ports = Error::Invalid("match the ordered learning ports");
    let row = f(&[lit(0), v("T")]);
    let other = f(&[lit(2)]);
    use Says::*;
    for (a, b, fits) in [
        (Roll, Is(0), false),
        (Roll, Is(1), true),
        (Roll, Plain, true),
        (Plain, Is(u32::MAX), false),
        (Plain, Is(MOST), true),
        (Bytes, Is(1), false),
        (Bytes, Is(0), true),
        // Neither of them fixes the length.
        (Bytes, Roll, false),
        (Bytes, Plain, true),
        (Bytes, Nothing, true),
        (Is(0), Nothing, true),
        (Is(0), Is(1), false),
    ] {
        for (a, b) in [(a, b), (b, a)] {
            let case = format!("{a:?} {b:?}");
            let result = |refusal: &Error| if fits { Ok(()) } else { Err(refusal.clone()) };
            // T is in the row that stays, or in the port itself.
            let edit = edited(&row, (&other, a), (&other, b));
            assert_eq!(edit, result(&boundary), "{case}");
            let edit = edited(&other, (&row, a), (&row, b));
            assert_eq!(edit, result(&boundary), "{case}");
            // Nothing joins the two lengths, so each design has its own.
            let edit = edited(&other, (&other, a), (&other, b));
            assert_eq!(edit, Ok(()), "{case}");
            for parts in [[a, b, Nothing], [a, Nothing, b], [Nothing, a, b]] {
                let record = recorded(parts.map(|says| (&row, says)));
                assert_eq!(record, result(&ports), "{parts:?}");
                let record = recorded(parts.map(|says| (&other, says)));
                assert_eq!(record, Ok(()), "{parts:?}");
            }
        }
    }
}

/// A port that both designs write the same proves that this size is equal, and nothing
/// about a length that cancels out or that the size does not tell.
#[test]
fn a_port_links_only_what_its_size_proves() {
    let boundary = Error::Invalid("match the replacement port type and role");
    let ports = Error::Invalid("match the ordered learning ports");
    let (t, u) = (|| v("T"), || v("U"));
    let times = |n: i64, d: Dim| Dim::Scale(n, Box::new(d));
    let one = |d: Dim| add(lit(1), d);
    let same = |d: Dim| (d.clone(), d);
    for ((a, b), linked) in [
        (same(t()), true),
        (same(one(t())), true),
        (same(times(2, t())), true),
        ((times(2, t()), add(t(), t())), true),
        ((t(), add(add(t(), u()), times(-1, u()))), true),
        // One is written with T, and T cancels out.
        ((one(times(0, t())), lit(1)), false),
        (same(one(times(0, t()))), false),
        ((one(add(t(), times(-1, t()))), lit(1)), false),
        ((one(times(4, t()).modulo(2).unwrap()), lit(1)), false),
        (same(one(times(4, t()).modulo(2).unwrap())), false),
        ((one(t().modulo(1).unwrap()), one(times(0, t()))), false),
        // Other lengths of T give the same size.
        (same(add(t(), u())), false),
        (same(t().modulo(2).unwrap()), false),
        (same(t().floor_div(2).unwrap()), false),
    ] {
        for (a, b) in [(&a, &b), (&b, &a)] {
            // T is two in one design and free in the other one.
            let two = &f(&[a.clone(), lit(2)]);
            let free = &f(&[b.clone(), t()]);
            let stays = &f(&[lit(3)]);
            let case = format!("{a:?} {b:?}");
            let result = |refusal: &Error| if linked { Ok(()) } else { Err(refusal.clone()) };
            let (is, any) = (Says::Is(2), Says::Nothing);
            let edit = edited(stays, (two, is), (free, any));
            assert_eq!(edit, result(&boundary), "{case}");
            let edit = edited(stays, (free, any), (two, is));
            assert_eq!(edit, result(&boundary), "{case}");
            let record = recorded([(two, is), (free, any), (two, is)]);
            assert_eq!(record, result(&ports), "{case}");
            let record = recorded([(two, is), (two, is), (free, any)]);
            assert_eq!(record, result(&ports), "{case}");
            let record = recorded([(free, any), (two, is), (two, is)]);
            assert_eq!(record, result(&ports), "{case}");
            // The same port on both sides is always right.
            let port = &f(&[a.clone(), a.clone()]);
            assert_eq!(edited(stays, (port, is), (port, any)), Ok(()), "{case}");
            assert_eq!(recorded([(port, is), (port, any), (port, any)]), Ok(()));
        }
    }
    // A length that the range of a design fixes may be written as its number.
    for (a, b) in [(one(t()), add(t(), u())), (add(u(), t()), one(t()))] {
        for (says, expected) in [
            (Says::Roll, Ok(())),
            (Says::Is(1), Ok(())),
            (Says::Is(0), Err(boundary.clone())),
        ] {
            let design = |d: &Dim, says: Says| {
                let mut g = AirBuilder::new();
                let mut ids = vec![weight(&mut g, f(&[lit(0), d.clone()]), 1)];
                ids.extend(known(&mut g, &[], &[range("U", 1, 1)]));
                ids.extend(says.rows(&mut g, true));
                let types = ids.iter().map(|&i| match &g.rows()[i].kind {
                    Kind::Op(op) => op.ty.clone(),
                    _ => unreachable!(),
                });
                let types: Vec<_> = types.collect();
                let ty = types[0].clone();
                let all = g.op(Op::builtin("tuple", Type::Tuple(types), 0), &ids);
                let at = g.op(Op::builtin("proj", ty, 0), &[all]);
                (g.region(&[], &[at]), at, g)
            };
            let (root, _, g) = design(&a, Says::Roll);
            let mut arena = Arena::default();
            let id = arena.intern(&g, root).unwrap();
            let (root, at, g) = design(&b, says);
            assert_eq!(g.validate(root), Ok(()));
            let edit = arena.replace(id, &[0], (&g, at)).map(drop);
            assert_eq!(edit, expected, "{a:?} {b:?} {says:?}");
        }
    }
    // A row that stays has the same T in both designs, but not if it cancels out.
    for (row, linked) in [
        (t(), true),
        (add(t(), u()), true),
        (one(times(0, t())), false),
        (one(times(4, t()).modulo(2).unwrap()), false),
    ] {
        let row = &f(&[row]);
        let (two, free) = (&f(&[lit(2)]), &f(&[t()]));
        let expected = if linked {
            Ok(())
        } else {
            Err(boundary.clone())
        };
        let (is, any) = (Says::Is(2), Says::Nothing);
        assert_eq!(edited(row, (two, is), (free, any)), expected, "{row:?}");
        assert_eq!(edited(row, (free, any), (two, is)), expected, "{row:?}");
    }
}

/// An edit whose finished design has no lengths. The port is written the same on both
/// sides, so the refusal names what is wrong and not the port.
#[test]
fn a_port_written_the_same_is_not_the_mistake() {
    let instance = "match each instance's typed ports and state specification";
    // The input has the size three in the row that stays, and this size is even.
    for size in [Dim::Scale(2, Box::new(v("T"))), add(v("T"), v("T"))] {
        let port = f(std::slice::from_ref(&size));
        let design = |name: &str, slot: u32| {
            let mut g = AirBuilder::new();
            let row = g.op(Op::builtin("input", f(&[lit(3)]), 5), &[]);
            let at = g.op(Op::builtin(name, port.clone(), slot), &[]);
            (g.region(&[], &[row, at]), at, g)
        };
        let (root, _, g) = design("weight", 1000);
        let mut arena = Arena::default();
        let id = arena.intern(&g, root).unwrap();
        let (root, at, g) = design("input", 5);
        assert!(g.validate(root).is_err());
        let edit = arena.replace(id, &[1], (&g, at)).map(drop);
        assert_eq!(edit, Err(Error::Invalid(instance)), "{size:?}");
    }
}

/// Sizes that are equal only within the ranges of their lengths. Without the ranges the
/// question has no end, and no answer is not a yes.
#[test]
fn only_a_proof_within_the_ranges_links_a_name() {
    let boundary = Error::Invalid("match the replacement port type and role");
    let ports = Error::Invalid("match the ordered learning ports");
    let t = |max: u32| range("T", 0, max);
    let one = |d: Dim| add(lit(1), d);
    // T * T + T is even, so the rest is always zero.
    let even = |max: u32| add(area(t(max), t(max)), v("T")).modulo(2).unwrap();
    // Long ranges and a large divisor.
    let long = |a: &str, b: &str| area(range(a, 0, 100_000), range(b, 0, 100_000));
    let rests = |n: i64| {
        let more = Dim::Scale(n, Box::new(v("V")));
        let sum = add(add(long("T", "U"), long("U", "V")), more);
        sum.modulo(1000).unwrap()
    };
    let (two, free) = (&f(&[lit(2)]), &f(&[v("T")]));
    let (is, any) = (Says::Is(2), Says::Nothing);
    for (row, linked) in [
        (one(even(4)), false),
        (one(even(100_000)), false),
        (add(one(even(4)), v("T")), true),
        (one(area(t(4), t(4)).modulo(2).unwrap()), true),
    ] {
        let stays = &f(std::slice::from_ref(&row));
        let expected = if linked {
            Ok(())
        } else {
            Err(boundary.clone())
        };
        assert_eq!(edited(stays, (two, is), (free, any)), expected, "{row:?}");
        assert_eq!(edited(stays, (free, any), (two, is)), expected, "{row:?}");
    }
    for (a, b, same) in [
        (one(even(4)), lit(1), true),
        (one(even(100_000)), lit(1), true),
        (add(even(4), v("U")), v("U"), true),
        (add(even(4), v("T")), v("T"), true),
        (rests(0), rests(1000), true),
        (rests(0), rests(1001), false),
        (one(even(4)), lit(2), false),
        (one(area(t(4), t(4)).modulo(2).unwrap()), lit(1), false),
        (add(even(4), v("U")), v("T"), false),
    ] {
        for (a, b) in [(&a, &b), (&b, &a)] {
            let case = format!("{a:?} {b:?}");
            let result = |refusal: &Error| if same { Ok(()) } else { Err(refusal.clone()) };
            let [a, b] = [a, b].map(|d| f(std::slice::from_ref(d)));
            let (stays, a, b) = (&f(&[lit(3)]), &a, &b);
            let edit = edited(stays, (a, any), (b, any));
            assert_eq!(edit, result(&boundary), "{case}");
            for parts in [[a, b, a], [a, a, b], [a, b, b]] {
                let record = recorded(parts.map(|ty| (ty, any)));
                assert_eq!(record, result(&ports), "{case}");
            }
        }
    }
}

/// A size that is zero for small lengths only. A region that takes an empty array may be
/// called with it if the ranges leave no greater length, and not without them.
#[test]
fn a_size_is_a_number_only_if_no_length_gives_another() {
    let half = |d: Dim| d.floor_div(2).unwrap();
    let called = |[t, u, w]: [Dim; 3], ranges: &[BoundedDim]| {
        let mut g = AirBuilder::new();
        let rest = w.clone().modulo(2).unwrap();
        let slots = [
            vec![half(w.clone()), rest],
            vec![w.clone(), half(t.clone())],
            vec![add(t, lit(1)), half(u)],
        ];
        let mut out = known(&mut g, &slots, ranges);
        let empty = f(&[lit(0)]);
        let x = new(&mut g, "param", empty.clone(), 0, &[]);
        let body = g.region(&[empty], &[x]);
        let arg = weight(&mut g, f(&[half(w)]), 1);
        let call = Op::new(lookup("call", 1).unwrap().clone(), f(&[lit(0)]), [0, 0]);
        out.push(g.apply(call, &[body], &[arg]));
        let root = g.region(&[], &out);
        g.validate(root)
    };
    let refused = Err(Error::Invalid(
        "match operand types, arity and result ports",
    ));
    let names = || [v("T"), v("U"), v("V")];
    // With U below 14, V is zero. With 14, T may be 6 and V 3, and half of it is 1.
    assert_eq!(called(names(), &[range("U", 0, 12)]), Ok(()));
    assert_eq!(called(names(), &[range("U", 0, 14)]), refused);
    assert_eq!(called(names(), &[]), refused);
    assert_eq!(called([lit(0), lit(2), lit(0)], &[]), Ok(()));
    assert_eq!(called([lit(6), lit(14), lit(3)], &[]), refused);
}

/// Numbers of elements above 128 bits. With finite ranges they still have an exact answer.
#[test]
fn a_very_large_number_of_elements_is_compared_exactly() {
    let top = |name: &str| range(name, u32::MAX - 1, u32::MAX);
    let big = |a: &str, b: &str| area(top(a), top(b));
    let wide = |a: &str, b: &str| area(range(a, 0, 1 << 20), range(b, 0, 1 << 20));
    let small = |name: &str, max: u32| area(range(name, 0, max), range("one", 1, 1));
    // Always zero.
    let even = || {
        let sum = add(area(range("W", 0, 9), range("W", 0, 9)), v("W"));
        sum.modulo(2).unwrap()
    };
    let huge = || area(range("M", MOST, MOST), range("M", MOST, MOST));
    let (tu, tt) = (|| big("T", "U"), || big("T", "T"));
    for (from, to, expected) in [
        (vec![tu(), v("T"), v("U")], vec![lit(0)], Err(COUNT)),
        (vec![tt(), tt(), tt()], vec![lit(7), lit(0)], Err(COUNT)),
        (vec![tt(), tu(), tt()], vec![tu(), tu(), tu()], Err(COUNT)),
        // Without elements in both if V is zero, and else not the same.
        (vec![tt(), tt(), small("V", 1)], vec![lit(0)], Err(COUNT)),
        (
            vec![tt(), tt(), small("V", 1), add(lit(1), even())],
            vec![tt(), small("V", 1), tt()],
            Ok(()),
        ),
        (
            vec![tt(), tt(), small("V", 1), add(lit(2), even())],
            vec![tt(), small("V", 1), tt()],
            Err(COUNT),
        ),
        (vec![tt(), tt(), small("V", 0)], vec![lit(0)], Ok(())),
        // Long ranges. One side is never greater, and one length shows the difference.
        (
            vec![wide("T", "V").modulo(3).unwrap(), wide("T", "U"), v("T")],
            vec![wide("T", "V").modulo(3).unwrap(), v("T")],
            Err(COUNT),
        ),
        (
            vec![wide("T", "U").floor_div(5).unwrap(), wide("T", "T")],
            vec![lit(0)],
            Err(COUNT),
        ),
        // The same with numbers only next to V.
        (
            vec![huge(), huge(), small("V", 1)],
            vec![lit(0)],
            Err(COUNT),
        ),
        (
            vec![huge(), huge(), huge(), small("V", 1)],
            vec![huge(), small("V", 1), huge(), add(huge(), even())],
            Ok(()),
        ),
    ] {
        for (from, to) in [(&from, &to), (&to, &from)] {
            let mut g = AirBuilder::new();
            let x = weight(&mut g, f(from), 1);
            let y = new(&mut g, "reshape", f(to), 0, &[x]);
            let root = g.region(&[], &[y]);
            assert_eq!(g.validate(root), expected, "{from:?} {to:?}");
        }
    }
}

/// A length has the range that its design declares. A product in a compared size gives it
/// no other one, also not in a term that is zero, so each way to write a size has the same
/// answer.
#[test]
fn a_length_keeps_the_range_of_its_design() {
    let boundary = Error::Invalid("match the replacement port type and role");
    let ports = Error::Invalid("match the ordered learning ports");
    let t = |max: u32| range("T", 0, max);
    let square = |max: u32| area(t(max), t(max));
    // It declares the range and is zero.
    let none = |max: u32| Dim::Scale(0, Box::new(area(t(max), range("one", 1, 1))));
    let gone = |max: u32| {
        let one = || area(range("one", 1, 1), t(max));
        add(one(), Dim::Scale(-1, Box::new(one())))
    };
    let any = Says::Nothing;
    for (a, small, b, large, same) in [
        // T * T is T up to one, and not up to four.
        (v("T"), 1, square(4), 4, false),
        (square(1), 1, v("T"), 4, false),
        (square(1), 1, v("T"), 1, true),
        (v("T"), 1, v("T"), 4, true),
        (square(1), 1, square(4), 4, true),
        (add(square(1), v("U")), 1, add(v("U"), square(4)), 4, true),
        // Zero up to one, and not up to four.
        (v("T").floor_div(2).unwrap(), 1, lit(0), 4, true),
        (square(4).floor_div(2).unwrap(), 4, lit(0), 1, false),
        (square(1).floor_div(2).unwrap(), 1, square(4), 4, false),
    ] {
        let ways = |d: &Dim, max: u32| {
            [
                d.clone(),
                add(d.clone(), none(max)),
                add(none(max), d.clone()),
                add(d.clone(), gone(max)),
            ]
        };
        for a in ways(&a, small) {
            for b in ways(&b, large) {
                // The second size declares the range of each design in all ways.
                let a = &f(&[a.clone(), add(lit(1), none(small))]);
                let b = &f(&[b, add(lit(1), none(large))]);
                let result = |refusal: &Error| if same { Ok(()) } else { Err(refusal.clone()) };
                for (a, b) in [(a, b), (b, a)] {
                    let edit = edited(&f(&[lit(3)]), (a, any), (b, any));
                    assert_eq!(edit, result(&boundary), "{a:?} {b:?}");
                    for parts in [[a, b, a], [a, a, b], [a, b, b]] {
                        let record = recorded(parts.map(|ty| (ty, any)));
                        assert_eq!(record, result(&ports), "{a:?} {b:?}");
                    }
                }
            }
        }
    }
}

/// A record with a type for the site and the signal, and for the context and its port. More
/// signals of the same site are for no rule.
fn declared(types: [&Type; 4], more: &[&Type]) -> Result<(), Error> {
    declared_with(types, more, &[], &[])
}
/// The same with slots in the model that say more about its lengths.
fn declared_with(
    [site, signal, context, port]: [&Type; 4],
    more: &[&Type],
    slots: &[Vec<Dim>],
    ranges: &[BoundedDim],
) -> Result<(), Error> {
    let mut g = AirBuilder::new();
    let mut op = Op::builtin("weight", site.clone(), 1);
    op.role = Role::Parameter {
        slot: 1,
        instance: 0,
    };
    let x = g.op(op, &[]);
    let mut said = AirBuilder::new();
    known(&mut said, slots, ranges);
    let mut rows = vec![];
    for row in said.rows() {
        let Kind::Op(op) = &row.kind else { continue };
        let mut op = op.as_ref().clone();
        let [slot, instance] = op.words;
        op.role = Role::Parameter { slot, instance };
        rows.push(g.op(op, &[]))
    }
    let root = g.region(&[], &[vec![x], rows].concat());
    let mut r = AirBuilder::new();
    let next = r.op(Op::builtin("const", site.clone(), 0), &[]);
    let mut state = Op::builtin("param", port.clone(), 2);
    state.role = Role::RuleState;
    let state = r.op(state, &[]);
    let step = r.region(&[site.clone(), site.clone(), port.clone()], &[next, state]);
    let signals = [signal].into_iter().chain(more.iter().copied());
    let signals = signals.map(|ty| Signal {
        mode: Mode::Local,
        site: x,
        port: 0,
        ty,
    });
    let mut parts = vec![((1, 0), Group::Local)];
    parts.extend(
        (1000..)
            .zip(slots)
            .map(|(slot, _)| ((slot, 0), Group::Frozen)),
    );
    parts.extend(
        (2000..)
            .zip(ranges)
            .map(|(slot, _)| ((slot, 0), Group::Frozen)),
    );
    let record = Learning {
        model: Body { graph: &g, root },
        objective: None,
        signals: signals.collect(),
        parts,
        contexts: vec![Context {
            name: "state",
            scope: Scope::Rule,
            ty: context,
        }],
        updates: vec![Update {
            body: Body {
                graph: &r,
                root: step,
            },
            signals: vec![0],
            writes: vec![0],
            contexts: vec![0],
            after: None,
        }],
    };
    record.check().map(drop)
}

/// A signal and a context have a declared type of their own. It may allow more lengths than
/// the design it belongs to, but not fewer, however the size is written.
#[test]
fn a_declared_type_allows_all_lengths_of_its_design() {
    let sides = |t: u32, u: u32| area(range("T", 0, t), range("U", 0, u));
    let none = |t: u32| Dim::Scale(0, Box::new(sides(t, 9)));
    let checked = |dims: [&Dim; 4]| {
        let types = dims.map(|d| f(std::slice::from_ref(d)));
        declared(types.each_ref(), &[])
    };
    let ports = Err(Error::Invalid("match the ordered learning ports"));
    let three = &lit(3);
    for (design, own, expected) in [
        (sides(9, 9), sides(9, 9), Ok(())),
        (sides(3, 9), sides(9, 9), Ok(())),
        (sides(3, 9), add(sides(9, 9), none(9)), Ok(())),
        (sides(9, 9), sides(3, 9), ports.clone()),
        (sides(9, 9), add(sides(9, 9), none(3)), ports.clone()),
        (v("T"), sides(3, 1), ports),
    ] {
        let (d, own) = (&design, &own);
        let case = format!("{d:?} {own:?}");
        assert_eq!(checked([d, own, three, three]), expected, "{case}");
        assert_eq!(checked([three, three, own, d]), expected, "{case}");
    }
}

/// The type of a signal or of a context is checked as it is written, like a type of the
/// design, also where a term changes nothing in the size.
#[test]
fn a_declared_type_is_checked_before_its_sizes() {
    let one = || range("one", 1, 1);
    let zero = |d: Dim| add(lit(3), Dim::Scale(0, Box::new(d)));
    let with = |b: BoundedDim| zero(area(b, one()));
    let [v0, v1] = [0, 1].map(|n| with(range("V", n, n)));
    let deep = |n| (0..n).fold(v("T"), |d, _| add(d, lit(1)));
    let wrong = || Err(Error::Invalid("match the ordered learning ports"));
    let site = f(&[lit(3), lit(3), area(range("T", 0, 9), one())]);
    let typed = |[a, b]: [Dim; 2]| f(&[a, b, area(range("T", 0, 9), one())]);
    for (sizes, expected) in [
        // One name with two ranges that have no common value, in one size and in two.
        (
            [zero(area(range("V", 0, 0), range("V", 1, 1))), lit(3)],
            wrong(),
        ),
        ([v0.clone(), v1.clone()], wrong()),
        ([with(range("T", 10, 12)), lit(3)], wrong()),
        ([with(range("", 0, 4)), lit(3)], wrong()),
        ([zero(v("")), lit(3)], wrong()),
        ([with(range("V", 4, 1)), lit(3)], wrong()),
        ([with(range("T", 9, 0)), lit(3)], wrong()),
        ([zero(deep(70)), lit(3)], Err(Error::Limit)),
        ([zero(deep(40)), lit(3)], Ok(())),
        ([with(range("T", 0, 9)), lit(3)], Ok(())),
        // A name that no row has is a length of its own, as in a new row.
        ([with(range("V", 0, 4)), lit(3)], Ok(())),
        ([zero(v("V")), lit(3)], Ok(())),
        ([v0.clone(), v0.clone()], Ok(())),
    ] {
        let ty = typed(sizes);
        // The same type in one more row of the design.
        let mut g = AirBuilder::new();
        let ids = [(&site, 1), (&ty, 2)].map(|(ty, slot)| weight(&mut g, ty.clone(), slot));
        let root = g.region(&[], &ids);
        assert_eq!(g.validate(root).is_ok(), expected.is_ok(), "{ty:?}");
        assert_eq!(
            declared([&site, &ty, &site, &site], &[]),
            expected,
            "{ty:?}"
        );
        assert_eq!(
            declared([&site, &site, &ty, &site], &[]),
            expected,
            "{ty:?}"
        );
        assert_eq!(declared([&site; 4], &[&ty]), expected, "{ty:?}");
    }
    // Two types of one design, each right alone.
    let [a, b] = [v0, v1].map(|d| typed([d, lit(3)]));
    for (first, second, expected) in [(&a, &a, Ok(())), (&a, &b, wrong()), (&b, &a, wrong())] {
        assert_eq!(declared([&site, first, &site, &site], &[second]), expected);
    }
    // The context belongs to the rule, which has names of its own.
    assert_eq!(declared([&site, &a, &b, &site], &[]), Ok(()));
}

/// A declared type has the answer that it has as a row, also with a length that no row
/// names. None of these sizes can be sealed, so nothing that opens a sealed design ever has
/// to answer.
#[test]
fn a_declared_type_has_the_answer_of_a_row() {
    let zero = |d: Dim| add(lit(3), Dim::Scale(0, Box::new(d)));
    let three = f(&[lit(3)]);
    let ports = Err(Error::Invalid("match the ordered learning ports"));
    for (size, row, record) in [
        (area(range("V", 0, 4), range("one", 1, 1)), Ok(()), Ok(())),
        (v("V"), Ok(()), Ok(())),
        (
            v(""),
            Err(Error::Invalid("name the symbolic dimension")),
            ports,
        ),
    ] {
        let ty = f(&[zero(size)]);
        let mut g = AirBuilder::new();
        let ids = [(&three, 0), (&ty, 1)].map(|(ty, slot)| weight(&mut g, ty.clone(), slot));
        let sum = new(&mut g, "add", three.clone(), 0, &ids);
        let root = g.region(&[], &[sum]);
        assert_eq!(g.validate(root), row, "{ty:?}");
        assert!(g.encode_segment(root).is_err(), "{ty:?}");
        assert_eq!(
            declared([&three, &ty, &three, &three], &[]),
            record,
            "{ty:?}"
        );
        assert_eq!(
            declared([&three, &three, &ty, &three], &[]),
            record,
            "{ty:?}"
        );
    }
}

/// A record with this declared type at one place: a signal, a signal on an input that only
/// the signal reads, or a context of the model, the objective or the rule. Each part has a
/// port of the one type, and one more row of the other.
fn placed(at: &str, [port, row]: [&Type; 2], ty: &Type) -> Result<(), Error> {
    let three = f(&[lit(3)]);
    let tapped = at == "tap";
    // Without the input that only the signal reads, no row of the model names its sizes.
    let own = if tapped { &three } else { port };
    let param = |g: &mut AirBuilder, at: u32, role: Role| {
        let mut op = Op::builtin("param", own.clone(), at);
        op.role = role;
        g.op(op, &[])
    };
    let more = |g: &mut AirBuilder| g.op(Op::builtin("const", row.clone(), 0), &[]);
    let mut g = AirBuilder::new();
    let mut op = Op::builtin("weight", own.clone(), 1);
    op.role = Role::Parameter {
        slot: 1,
        instance: 0,
    };
    let x = g.op(op, &[]);
    let ids = [x, more(&mut g), param(&mut g, 0, Role::Value)];
    let root = g.region(std::slice::from_ref(own), &ids);
    let site = if tapped {
        new(&mut g, "input", port.clone(), 2, &[])
    } else {
        x
    };
    let mut o = AirBuilder::new();
    let mut loss = Op::builtin("const", f(&[]), 0);
    loss.role = Role::Objective;
    let ids = [o.op(loss, &[]), more(&mut o), param(&mut o, 2, Role::Value)];
    let end = o.region(&[own.clone(), row.clone(), own.clone()], &ids);
    let mut r = AirBuilder::new();
    let next = r.op(Op::builtin("const", own.clone(), 0), &[]);
    // Its row has to be read, and the results are all taken.
    let ids = [next, more(&mut r)];
    let both = Type::Tuple(vec![own.clone(), row.clone()]);
    let both = new(&mut r, "tuple", both, 0, &ids);
    let next = new(&mut r, "proj", own.clone(), 0, &[both]);
    let state = param(&mut r, 2, Role::RuleState);
    let step = r.region(&[own.clone(), port.clone(), own.clone()], &[next, state]);
    let types = ["signal", "model", "objective", "rule"].map(|name| {
        let here = name == at || name == "signal" && tapped;
        let plain = if name == "signal" { port } else { own };
        if here { ty } else { plain }
    });
    let scopes = [Scope::Model, Scope::Objective, Scope::Rule];
    let contexts = scopes.into_iter().zip(&types[1..]);
    let contexts = contexts.map(|(scope, ty)| Context {
        name: "context",
        scope,
        ty,
    });
    let record = Learning {
        model: Body { graph: &g, root },
        objective: Some(Body {
            graph: &o,
            root: end,
        }),
        signals: vec![Signal {
            mode: Mode::Local,
            site,
            port: 0,
            ty: types[0],
        }],
        parts: vec![((1, 0), Group::Local)],
        contexts: contexts.collect(),
        updates: vec![Update {
            body: Body {
                graph: &r,
                root: step,
            },
            signals: vec![0],
            writes: vec![0],
            contexts: vec![2],
            after: None,
        }],
    };
    record.check().map(drop)
}

#[test]
fn a_cancelled_length_does_not_restrict_a_learning_port() {
    let u = || v("U");
    let scale = |n, d| Dim::Scale(n, Box::new(d));
    let bounded = area(range("U", 1, 5), range("one", 1, 1));
    let ty = f(&[add(lit(3), scale(0, bounded))]);
    let row = f(&[lit(2)]);
    let parity = |d: Dim| d.modulo(2).unwrap();
    let half = |d: Dim| d.floor_div(2).unwrap();
    for size in [
        lit(3),
        add(lit(3), scale(0, u())),
        add(add(lit(3), u()), scale(-1, u())),
        add(lit(3), scale(2, u()).modulo(2).unwrap()),
        add(lit(2), add(parity(u()), parity(add(u(), lit(1))))),
        add(
            add(lit(3), half(half(u()))),
            scale(-1, u().floor_div(4).unwrap()),
        ),
    ] {
        let port = f(std::slice::from_ref(&size));
        for at in ["signal", "model", "objective", "rule"] {
            assert_eq!(placed(at, [&port, &row], &ty), Ok(()), "{at} {size:?}");
        }
    }
}

/// The design that a declared type belongs to has all its rows, also those that only a
/// signal reads, and a length that they fix is this number in the declared type too.
#[test]
fn a_declared_type_is_checked_with_all_rows_of_its_design() {
    let huge = |d: Dim| (0..2).fold(d, |d, _| Dim::Scale(1 << 62, Box::new(d)));
    let zero = |size: Dim, d: Dim| add(size, Dim::Scale(0, Box::new(d)));
    let times = |min, max| area(range("T", min, max), range("one", 1, 1));
    let ports = Err(Error::Invalid("match the ordered learning ports"));
    let [t, two, eight] = [v("T"), lit(2), times(8, 8)];
    for (port, row, size, expected) in [
        (&t, &two, t.clone(), Ok(())),
        (&t, &two, zero(t.clone(), times(0, u32::MAX)), Ok(())),
        (&t, &two, zero(t.clone(), times(0, 0)), ports),
        (&lit(3), &eight, zero(lit(3), v("T")), Ok(())),
        (
            &lit(3),
            &eight,
            zero(lit(3), huge(lit(8))),
            Err(Error::Limit),
        ),
        // It has no number as it is written, but the length is eight.
        (
            &lit(3),
            &eight,
            zero(lit(3), huge(v("T"))),
            Err(Error::Limit),
        ),
        (&lit(3), &two, zero(lit(3), huge(v("T"))), Ok(())),
    ] {
        let [port, row, ty] = [port, row, &size].map(|d| f(std::slice::from_ref(d)));
        // Each row alone, and then all of them in one design.
        let mut g = AirBuilder::new();
        let ids = [(&port, 0), (&row, 1), (&ty, 2)];
        let ids = ids.map(|(ty, slot)| weight(&mut g, ty.clone(), slot));
        let root = g.region(&[], &ids);
        let limit = g.validate(root) == Err(Error::Limit);
        assert_eq!(limit, expected == Err(Error::Limit), "{size:?}");
        for at in ["signal", "tap", "model", "objective", "rule"] {
            assert_eq!(placed(at, [&port, &row], &ty), expected, "{at} {size:?}");
        }
    }
}

/// A declared type does not limit the lengths of its design. So it is not the size of the
/// port if some of these lengths make it no possible size, also if all others make it equal.
#[test]
fn a_declared_size_has_a_value_for_all_lengths_of_its_design() {
    let huge = |d: Dim| (0..2).fold(d, |d, _| Dim::Scale(1 << 51, Box::new(d)));
    let times = |min, max| area(range("T", min, max), range("one", 1, 1));
    let ports = || Err(Error::Invalid("match the ordered learning ports"));
    let mut wrong = vec![];
    let two = || lit(2);
    // The length less one, and with a floor that is zero for each length that is not zero.
    let sign = |d: Dim| add(d, lit(MOST)).floor_div(u32::MAX.into()).unwrap();
    for (row, size, expected) in [
        // Below zero, and above the greatest size.
        (times(0, 9), less(2, times(0, 9)), ports()),
        (
            times(0, 9),
            add(two(), Dim::Scale(-4, Box::new(v("T")))),
            ports(),
        ),
        (times(0, 9), add(two(), huge(v("T"))), ports()),
        (times(0, 1), add(two(), huge(v("T"))), ports()),
        (times(0, u32::MAX), add(two(), huge(v("T"))), ports()),
        // It is two for all lengths but the greatest one.
        (
            times(0, 9),
            add(two(), huge(v("T").floor_div(9).unwrap())),
            ports(),
        ),
        // The same without a length that makes it no possible size.
        (times(0, 0), add(two(), huge(v("T"))), Ok(())),
        (
            times(0, 8),
            add(two(), huge(v("T").floor_div(9).unwrap())),
            Ok(()),
        ),
        (times(1, 9), add(lit(1), sign(v("T"))), Ok(())),
    ] {
        let [port, row, ty] = [two(), row, size].map(|d| f(&[d]));
        for at in ["signal", "tap", "model", "objective", "rule"] {
            let found = placed(at, [&port, &row], &ty);
            if found != expected {
                wrong.push(format!("{at} {ty:?}: {found:?}"))
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The parts of a record run with one set of lengths. So a declared size needs a possible
/// value for the lengths that they allow together, and a length that the model fixes counts
/// for the objective only if a port proves that both have the same one.
#[test]
fn a_declared_size_has_a_value_for_all_lengths_of_the_record() {
    let times = |max| area(range("T", 0, max), range("one", 1, 1));
    let ports = || Err(Error::Invalid("match the ordered learning ports"));
    // The model fixes the length by a range or by a slot, or it does not.
    let fixed = [vec![times(0)], vec![v("T"), lit(0)]];
    let free = [vec![times(9)], vec![v("T"), times(9)]];
    let cases = fixed.iter().map(|rows| (rows, Ok(())));
    for (rows, linked) in cases.chain(free.iter().map(|rows| (rows, ports()))) {
        // The port has this length in both designs, or it says nothing about it.
        for (port, expected) in [(v("T"), linked), (lit(5), ports())] {
            let port = f(&[port]);
            let mut types = vec![port.clone()];
            types.extend(rows.iter().map(|d| f(std::slice::from_ref(d))));
            // The other rows are read, but the port is the only result.
            let mut g = AirBuilder::new();
            let slots = [0].into_iter().chain(std::iter::repeat(1));
            let ids = types.iter().zip(slots);
            let ids: Vec<_> = ids
                .map(|(ty, slot)| new(&mut g, "input", ty.clone(), slot, &[]))
                .collect();
            let all = new(&mut g, "tuple", Type::Tuple(types), 0, &ids);
            let result = new(&mut g, "proj", port.clone(), 0, &[all]);
            let root = g.region(&[], &[result]);
            let mut o = AirBuilder::new();
            let mut loss = Op::builtin("const", f(&[]), 0);
            loss.role = Role::Objective;
            let loss = o.op(loss, &[]);
            let own = o.op(Op::builtin("const", f(&[v("T")]), 0), &[]);
            let context = o.op(Op::builtin("param", f(&[lit(2)]), 1), &[]);
            let end = o.region(&[port.clone(), f(&[lit(2)])], &[loss, own, context]);
            let ty = f(&[add(lit(2), Dim::Scale(-4, Box::new(v("T"))))]);
            let record = Learning {
                model: Body { graph: &g, root },
                objective: Some(Body {
                    graph: &o,
                    root: end,
                }),
                signals: vec![],
                parts: vec![],
                contexts: vec![Context {
                    name: "context",
                    scope: Scope::Objective,
                    ty: &ty,
                }],
                updates: vec![],
            };
            assert_eq!(record.check().map(drop), expected, "{rows:?} {port:?}");
        }
    }
}

/// Each pair of sizes has an answer of its own. So a declared size that is not decided for the
/// size of its port has the refusal of the limit, whatever the other rows of the design are.
#[test]
fn an_open_answer_does_not_depend_on_an_unrelated_row() {
    let huge = |d: Dim| (0..2).fold(d, |d, _| Dim::Scale(1 << 62, Box::new(d)));
    // Both numbers are too large for the arithmetic.
    let rest = |n: u32| add(lit(n), huge(lit(8)).modulo(2).unwrap());
    let times = |min, max| area(range("T", min, max), range("one", 1, 1));
    let mut wrong = vec![];
    for port in [lit(3), v("U")] {
        for row in [lit(1), lit(2), lit(3), lit(4), v("T"), v("U"), times(2, 2)] {
            let [port, row] = [&port, &row].map(|d| f(std::slice::from_ref(d)));
            for at in ["signal", "tap", "model", "objective", "rule"] {
                let found = placed(at, [&port, &row], &f(&[rest(3)]));
                if found != Err(Error::Limit) {
                    wrong.push(format!("{at} {port:?} {row:?}: {found:?}"))
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// One declared size may have no answer for one size and be told apart from another one in the
/// same design. The port decides which of the two answers counts, whatever the other row is.
#[test]
fn an_open_pair_and_a_mismatch_of_one_size_are_two_answers() {
    // Half of a square is an even number, but no rule for sums says so.
    let square = area(range("V", 0, u32::MAX), range("V", 0, u32::MAX));
    let half = square.floor_div(2).unwrap().modulo(2).unwrap();
    let ty = &f(&[add(lit(3), half)]);
    let ports = Err(Error::Invalid("match the ordered learning ports"));
    let cases = [(3, 2, Err(Error::Limit)), (2, 3, ports.clone())];
    let cases = cases
        .into_iter()
        .chain([(3, 4, Err(Error::Limit)), (4, 3, ports)]);
    // Each question goes on up to the limit, so they run side by side.
    std::thread::scope(|scope| {
        for (port, row, expected) in cases {
            for at in ["signal", "tap", "model", "objective", "rule"] {
                let expected = expected.clone();
                scope.spawn(move || {
                    let [port, row] = [port, row].map(|n| f(&[lit(n)]));
                    let found = placed(at, [&port, &row], ty);
                    assert_eq!(found, expected, "{at} {port:?} {row:?}");
                });
            }
        }
    });
}

/// A size that is too large for the arithmetic at some length has no known value there. This
/// does not make it another size, so the proof decides, for a declared type and for a row.
#[test]
fn a_value_that_is_too_large_does_not_tell_two_sizes_apart() {
    let huge = |d: Dim| (0..2).fold(d, |d, _| Dim::Scale(1 << 62, Box::new(d)));
    let all = area(range("T", 0, u32::MAX), range("one", 1, 1));
    let ports = Error::Invalid("match the ordered learning ports");
    let operands = Error::Invalid("match operand types, arity and result ports");
    for (n, declared, row) in [(3, Ok(()), Ok(())), (4, Err(ports), Err(operands))] {
        let size = add(lit(n), huge(v("T")).modulo(2).unwrap());
        let [three, more, ty] = [lit(3), all.clone(), size].map(|d| f(&[d]));
        for at in ["signal", "tap", "model", "objective", "rule"] {
            assert_eq!(placed(at, [&three, &more], &ty), declared, "{at}");
        }
        let mut g = AirBuilder::new();
        let ids = [(&more, 0), (&three, 1), (&ty, 2)];
        let [more, a, b] = ids.map(|(ty, slot)| weight(&mut g, ty.clone(), slot));
        let sum = new(&mut g, "add", three.clone(), 0, &[a, b]);
        let root = g.region(&[], &[more, sum]);
        assert_eq!(g.validate(root), row);
    }
}

/// The port is the same size on both sides, so the mistake is the slot with two sizes. The
/// finished design has the same refusal alone.
#[test]
fn a_slot_with_two_sizes_is_the_mistake_and_not_the_port() {
    let slot = Error::Invalid(
        "an input or weight slot holds one value, read it with one type or use another slot",
    );
    let [t, two] = [f(&[v("T")]), f(&[lit(2)])];
    let three = f(&[area(range("T", 3, 3), range("one", 1, 1))]);
    let mut g = AirBuilder::new();
    let ids = [weight(&mut g, t.clone(), 9), weight(&mut g, two.clone(), 1)];
    let root = g.region(&[], &ids);
    let mut arena = Arena::default();
    let id = arena.intern(&g, root).unwrap();
    // The new part fixes T with the second type, and its slot has the size two in a row
    // that stays.
    for (second, other, expected) in [
        (&three, 1, Err(slot.clone())),
        (&t, 1, Ok(())),
        (&three, 2, Ok(())),
    ] {
        let mut g = AirBuilder::new();
        let x = weight(&mut g, t.clone(), other);
        let y = new(&mut g, "input", second.clone(), 1, &[]);
        let at = new(&mut g, "add", t.clone(), 0, &[x, y]);
        let row = weight(&mut g, two.clone(), 1);
        let root = g.region(&[], &[at, row]);
        assert_eq!(g.validate(root), expected);
        assert_eq!(arena.replace(id, &[0], (&g, at)).map(drop), expected);
    }
}

/// A name counts in a port only if the size depends on it. A design that fixes a length may
/// leave it out, also where the other one writes it in a term that changes nothing.
#[test]
fn a_port_has_one_answer_in_all_its_spellings() {
    let boundary = Error::Invalid("match the replacement port type and role");
    let ports = Error::Invalid("match the ordered learning ports");
    let scale = |n: i64, d: Dim| Dim::Scale(n, Box::new(d));
    let any = Says::Nothing;
    let both = || add(v("T"), v("U"));
    // The ranges of T and of U in the first and in the second design.
    for (a, first, b, second, same) in [
        (v("U"), [(0, 1), (1, 1)], both(), [(0, 0), (0, 1)], true),
        (v("U"), [(0, 1), (0, 5)], both(), [(0, 0), (0, 9)], true),
        (v("U"), [(0, 1), (0, 5)], both(), [(0, 1), (0, 5)], false),
        (v("U"), [(0, 0), (0, 5)], both(), [(0, 1), (0, 5)], false),
        (v("U"), [(0, 0), (0, 5)], both(), [(1, 1), (0, 5)], false),
        // V is zero in one design, and T in the other one, so both are U.
        (
            both(),
            [(0, 0), (0, 5)],
            add(v("U"), area(range("T", 0, 9), range("none", 0, 0))),
            [(0, 9), (0, 5)],
            true,
        ),
    ] {
        let ways = |d: &Dim, [t, u]: [(u32, u32); 2]| {
            let square = area(range("T", t.0, t.1), range("T", t.0, t.1));
            let even = [
                scale(0, v("T")),
                add(v("T"), scale(-1, v("T"))),
                v("T").modulo(1).unwrap(),
                scale(2, v("T")).modulo(2).unwrap(),
                add(square, v("T")).modulo(2).unwrap(),
            ];
            let more = even.map(|zero| add(d.clone(), zero));
            let declared = [("T", t), ("U", u)].map(|(name, (min, max))| {
                let size = area(range(name, min, max), range("one", 1, 1));
                add(lit(1), scale(0, size))
            });
            [vec![d.clone()], more.to_vec()]
                .concat()
                .into_iter()
                .map(move |d| {
                    let [t, u] = declared.clone();
                    f(&[d, t, u])
                })
        };
        for a in &ways(&a, first).collect::<Vec<_>>() {
            for b in &ways(&b, second).collect::<Vec<_>>() {
                let result = |refusal: &Error| if same { Ok(()) } else { Err(refusal.clone()) };
                for (a, b) in [(a, b), (b, a)] {
                    let edit = edited(&f(&[lit(3)]), (a, any), (b, any));
                    assert_eq!(edit, result(&boundary), "{a:?} {b:?}");
                    let record = recorded([a, b, a].map(|ty| (ty, any)));
                    assert_eq!(record, result(&ports), "{a:?} {b:?}");
                }
            }
        }
    }
}

/// The same size with a term that changes nothing. Its name is in no other size.
fn spellings(d: &Dim, name: &str) -> Vec<Dim> {
    let scale = |n: i64, d: Dim| Dim::Scale(n, Box::new(d));
    let sum = |a: Dim, b: Dim, c: Dim| add(add(a, b), c);
    let half = |d: Dim| d.floor_div(2).unwrap();
    vec![
        d.clone(),
        add(d.clone(), scale(0, v(name))),
        sum(d.clone(), v(name), scale(-1, v(name))),
        add(d.clone(), v(name).modulo(1).unwrap()),
        add(d.clone(), scale(2, v(name)).modulo(2).unwrap()),
        add(d.clone(), scale(0, v(name))).floor_div(1).unwrap(),
        sum(d.clone(), half(scale(2, v(name))), scale(-1, v(name))),
        add(
            half(add(scale(2, d.clone()), scale(2, v(name)))),
            scale(-1, v(name)),
        ),
        // Three times this name, less one of it, and twice its half without the rest.
        sum(
            half(add(scale(2, d.clone()), scale(3, v(name)))),
            scale(-1, v(name)),
            scale(-1, half(v(name))),
        ),
        sum(
            add(d.clone(), v(name)),
            scale(-2, half(v(name))),
            scale(-1, v(name).modulo(2).unwrap()),
        ),
    ]
}

/// Line 3409. An unread row that needs an axis with an element is a possible fault only if
/// some lengths of the design leave the axis empty, however its size is written.
#[test]
fn an_unread_row_that_cannot_fail_may_be_dropped() {
    let unread = Error::Invalid("return the terminal dependency of each mandatory effect");
    let one = || range("one", 1, 1);
    let sized = |least| area(range("T", least, 4), one());
    let within = |least| [range("T", least, 4)];
    let mut cases = vec![];
    for d in spellings(&lit(3), "T") {
        cases.push((d, vec![], vec![], true))
    }
    for (least, right) in [(1, true), (0, false)] {
        for d in spellings(&sized(least), "U") {
            cases.push((d, vec![], vec![], right))
        }
        // Another row declares the range, also in a term that changes nothing.
        cases.push((v("T"), vec![], within(least).to_vec(), right));
        cases.push((add(lit(1), v("T")), vec![], vec![], true));
        // This needs the range of the other row and the one that it has itself.
        let both = add(v("T"), area(range("V", 1, 4), one()));
        let both = add(both, Dim::Scale(-1, Box::new(lit(1))));
        cases.push((both, vec![], within(least).to_vec(), right));
    }
    // The slots of the design say it.
    cases.push((v("T"), vec![vec![v("T"), lit(2)]], vec![], true));
    cases.push((v("T"), vec![vec![v("T"), v("U")]], vec![], false));
    cases.push((v("T"), vec![], vec![], false));
    // It is one or two.
    let odd = |d: Dim| add(lit(1), d.modulo(2).unwrap());
    cases.push((odd(v("T")), vec![], vec![], true));
    for (d, slots, ranges, right) in cases {
        for name in ["reduce_max", "roll", "reshape", "exp"] {
            for loose in [false, true] {
                let mut g = AirBuilder::new();
                let mut reads = known(&mut g, &slots, &ranges);
                let x = weight(&mut g, f(&[d.clone(), lit(2)]), 1);
                match name {
                    "reduce_max" => new(&mut g, name, f(&[lit(2)]), 1, &[x]),
                    "reshape" => new(&mut g, name, f(&[lit(2), d.clone()]), 0, &[x]),
                    _ => new(&mut g, name, f(&[d.clone(), lit(2)]), 0, &[x]),
                };
                reads.push(match loose {
                    false => x,
                    // No row of the design reads the same one, so the lengths of the design
                    // say nothing about it.
                    true => weight(&mut g, f(&[lit(1)]), 2),
                });
                let root = g.region(&[], &reads);
                let right = right && !(loose && slots.len() + ranges.len() > 0);
                let expected = if right || name == "exp" {
                    Ok(())
                } else {
                    Err(unread.clone())
                };
                assert_eq!(g.validate(root), expected, "{name} {loose} {d:?}");
            }
        }
    }
    // Rows that no design reads and that read none say nothing about the lengths of one, also
    // where there are two designs.
    for (known, designs) in [(false, 1), (true, 1), (false, 2), (true, 2)] {
        let mut g = AirBuilder::new();
        let x = weight(&mut g, f(&[v("T")]), 1);
        new(&mut g, "reduce_max", f(&[]), 1, &[x]);
        let least = weight(&mut g, f(&[sized(1)]), 2);
        if designs == 2 {
            let other = weight(&mut g, f(&[lit(1)]), 3);
            g.region(&[], &[other]);
        }
        let root = g.region(&[], &[x, least][..1 + usize::from(known)]);
        let expected = if known { Ok(()) } else { Err(unread.clone()) };
        assert_eq!(g.validate(root), expected, "{known} {designs}");
    }
}

/// Lines 3351, 3352. A length that a size does not depend on is no length of this size, so
/// it does not need a range where the size is multiplied with another one.
#[test]
fn a_length_that_cancels_needs_no_range() {
    let small = || area(range("U", 0, 1), range("one", 1, 1));
    // What is always zero, but not by the words alone: the names are W and W.
    let rest = |n: i64| v("W").modulo(n).unwrap();
    let hidden = [
        add(
            rest(6).modulo(3).unwrap(),
            Dim::Scale(-1, Box::new(rest(3))),
        ),
        add(rest(4), v("W")).modulo(2).unwrap(),
    ];
    let mut ways = spellings(&small(), "W");
    ways.extend(hidden.map(|zero| add(small(), zero)));
    let reshape = |from: &[&Dim], to: &[&Dim]| {
        let [from, to] = [from, to].map(|dims| dims.iter().map(|&d| d.clone()).collect::<Vec<_>>());
        let mut g = AirBuilder::new();
        let x = weight(&mut g, f(&from), 1);
        let y = new(&mut g, "reshape", f(&to), 0, &[x]);
        let root = g.region(&[], &[y]);
        g.validate(root)
    };
    for a in &ways {
        for b in &ways {
            // Zero and one are their own squares.
            assert_eq!(reshape(&[a], &[a, b]), Ok(()), "{a:?} {b:?}");
            assert_eq!(reshape(&[a, b], &[b]), Ok(()), "{a:?} {b:?}");
        }
        // A size that depends on the length still has no such question.
        let wide = add(a.clone(), v("W"));
        assert_eq!(reshape(&[&wide], &[&wide, a]), Err(COUNT), "{a:?}");
    }
}

#[test]
fn a_constant_extent_uses_only_legal_lengths() {
    // Only odd W give a legal size, so each axis has two elements.
    let triple = Dim::Scale(3, Box::new(v("W").modulo(2).unwrap()));
    let d = add(triple, Dim::Scale(-1, Box::new(lit(1))));
    for (count, expected) in [(1, Err(COUNT)), (4, Ok(()))] {
        let mut g = AirBuilder::new();
        let x = weight(&mut g, f(&[d.clone(), d.clone()]), 0);
        let y = new(&mut g, "reshape", f(&[lit(count)]), 0, &[x]);
        let root = g.region(&[], &[y]);
        assert_eq!(g.validate(root), expected, "{count}");
    }
}

#[test]
fn an_unrelated_length_cannot_bound_a_product_by_its_name() {
    for name in ["V", "other:W", "0:W", "1:W", "2:W"] {
        let mut g = AirBuilder::new();
        let mut yields = known(&mut g, &[], &[range(name, 0, 0)]);
        let d = v("W").floor_div(1 << 31).unwrap();
        let x = weight(&mut g, f(std::slice::from_ref(&d)), 0);
        yields.push(new(&mut g, "reshape", f(&[d.clone(), d]), 0, &[x]));
        let root = g.region(&[], &yields);
        assert_eq!(g.validate(root), Err(COUNT), "{name}");
    }
}

/// Line 3352. Small ranges are decided, and the same in every spelling: a record where the
/// slots of the model say more about its lengths.
#[test]
fn small_ranges_are_decided_in_every_spelling() {
    let scale = |n: i64, d: Dim| Dim::Scale(n, Box::new(d));
    let one = || range("one", 1, 1);
    let (t, u) = (|| range("T", 2, 4), || range("U", 1, 6));
    let slots = [
        vec![v("V"), scale(4, v("U").modulo(2).unwrap())],
        vec![area(t(), t()), v("U")],
    ];
    let site = f(&[scale(3, add(v("V"), v("T"))), area(t(), u())]);
    let inside = |d: &Dim| f(&[lit(1), add(d.clone(), scale(0, area(u(), one())))]);
    for a in spellings(&v("U"), "U") {
        for b in spellings(&v("U"), "W") {
            let [a, b] = [&a, &b].map(inside);
            let types = [&site, &site, &a, &b];
            let found = declared_with(types, &[], &slots, &[t(), u()]);
            assert_eq!(found, Ok(()), "{a:?} {b:?}");
        }
    }
}

/// An unread row counts for each design that it reads. One that reads no design counts for
/// every design. What a row reads counts where the row counts.
#[test]
fn a_wrong_unread_row_is_refused_by_every_design_that_it_counts_for() {
    let mut seed = 1_u64;
    let mut below = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 33) as usize % n
    };
    let mut seen = std::collections::BTreeMap::new();
    for case in 0..4000 {
        let mut g = AirBuilder::new();
        let mut rows: Vec<_> = [1, 2].map(|k| weight(&mut g, f(&[lit(3)]), k)).into();
        rows.push(g.op(Op::builtin("const", f(&[lit(3)]), 0), &[]));
        let count = 1 + below(7);
        // One row in most cases says that its result has another size.
        let wrong = (case % 4 != 0).then(|| 3 + below(count));
        let mut links = vec![vec![]; 3];
        for i in 3..3 + count {
            // Few rows read a design directly.
            let mut read = || match below(4) {
                0 => below(2),
                _ => 2 + below(i - 2),
            };
            let from = [read(), read()];
            let size = if wrong == Some(i) { 4 } else { 3 };
            let op = Op::builtin("add", f(&[lit(size)]), 0);
            rows.push(g.op(op, &from.map(|j| rows[j])));
            links.push(from.to_vec())
        }
        // The designs that a row reads, and those of the rows that read it.
        let mut reads = vec![[true, false], [false, true], [false; 2]];
        for links in &links[3..] {
            let all = [0, 1].map(|d| links.iter().any(|&j| reads[j][d]));
            reads.push(all)
        }
        let mut owners = reads.clone();
        let mut counts = vec![[false; 2]; links.len()];
        for i in (3..links.len()).rev() {
            for d in [0, 1] {
                counts[i][d] |= reads[i][d] || owners[i] == [false; 2]
            }
            for &j in &links[i] {
                for d in [0, 1] {
                    owners[j][d] |= owners[i][d];
                    counts[j][d] |= counts[i][d]
                }
            }
        }
        let expected = wrong.map_or([true; 2], |i| counts[i].map(|counts| !counts));
        let roots = [0, 1].map(|d| g.region(&[], &[rows[d]]));
        let accepted = roots.map(|root| g.validate(root).is_ok());
        assert_eq!(accepted, expected, "{case} {wrong:?} {links:?}");
        *seen.entry(expected).or_insert(0) += 1
    }
    assert!(
        seen.len() == 4 && seen.values().all(|&n| n > 100),
        "{seen:?}"
    );
}

#[test]
fn a_malformed_row_that_reads_no_design_refuses_every_design() {
    let ty = || f(&[lit(3)]);
    // Rows 0 and 1 are the reads of the two designs, row 2 is a constant, row 3 is wrong.
    let wrong = [
        (vec![2, 999], "replace a dangling link"),
        (
            vec![2, 3],
            "use explicit carry and delay instead of a cycle",
        ),
        (vec![2], "select two distinct operand ports"),
    ];
    for (links, expected) in wrong {
        for reader in [0, 1] {
            let mut g = AirBuilder::new();
            for slot in [1, 2] {
                weight(&mut g, ty(), slot);
            }
            g.op(Op::builtin("const", ty(), 0), &[]);
            assert_eq!(new(&mut g, "add", ty(), 0, &links), 3);
            // An unread row of one design reads the same constant. That does not make the wrong
            // row one of this design.
            new(&mut g, "add", ty(), 0, &[reader, 2]);
            for read in [0, 1] {
                let root = g.region(&[], &[read]);
                let answer = g.validate(root);
                assert_eq!(answer, Err(Error::Invalid(expected)), "{reader} {read}");
            }
        }
    }
}

#[test]
fn unread_sums_that_share_an_operand_must_agree_on_a_weight_slot() {
    let mut g = AirBuilder::new();
    let two = weight(&mut g, f(&[lit(2)]), 1);
    let shared = weight(&mut g, f(&[lit(2)]), 0);
    let x = weight(&mut g, f(&[v("T")]), 1);
    new(&mut g, "add", f(&[lit(2)]), 0, &[two, shared]);
    new(&mut g, "add", f(&[v("T")]), 0, &[x, shared]);
    let root = g.region(&[], &[x]);
    assert_eq!(g.validate(root), Ok(()));
}

#[test]
fn an_unread_roll_cannot_borrow_a_range_from_an_unread_sum() {
    let ty = || f(&[v("T")]);
    let unread = Error::Invalid("return the terminal dependency of each mandatory effect");
    let check = |reads_design, roll| {
        let mut g = AirBuilder::new();
        let x = weight(&mut g, ty(), 0);
        let c = if reads_design {
            x
        } else {
            new(&mut g, "const", ty(), 0, &[])
        };
        let size = area(range("T", 1, 4), range("one", 1, 1));
        let e = new(&mut g, "const", f(&[size]), 0, &[]);
        new(&mut g, "add", ty(), 0, &[c, e]);
        if roll {
            new(&mut g, "roll", ty(), 256, &[c]);
        }
        let root = g.region(&[], &[x]);
        g.validate(root)
    };
    assert_eq!(check(false, false), Ok(()));
    assert_eq!(check(true, false), Ok(()));
    let answers = [false, true].map(|reads| check(reads, true));
    assert_eq!(answers, [Err(unread.clone()), Err(unread)]);
}

#[test]
fn an_unread_roll_cannot_borrow_a_range_through_a_shared_constant() {
    let ty = || f(&[v("T")]);
    let mut g = AirBuilder::new();
    let mut yields = known(&mut g, &[], &[range("T", 1, 4)]);
    let x = weight(&mut g, ty(), 0);
    yields.push(x);
    let c = g.op(Op::builtin("const", ty(), 0), &[]);
    new(&mut g, "roll", ty(), 0, &[c]);
    new(&mut g, "add", ty(), 0, &[x, c]);
    let root = g.region(&[], &yields);
    let unread = Error::Invalid("return the terminal dependency of each mandatory effect");
    assert_eq!(g.validate(root), Err(unread));
}

#[test]
fn a_range_with_one_value_names_the_marker_before_another_mistake() {
    let marker = Error::Invalid("use the legacy marker only at aggregate ports");
    for (min, expected) in [(u32::MAX, marker), (MOST, COUNT)] {
        let mut g = AirBuilder::new();
        let mut yields = known(&mut g, &[], &[range("T", min, u32::MAX)]);
        let a = weight(&mut g, f(&[v("T")]), 0);
        yields.push(new(&mut g, "reshape", f(&[lit(7), lit(0)]), 0, &[a]));
        let root = g.region(&[], &yields);
        assert_eq!(g.validate(root), Err(expected), "{min}");
    }
}

/// Line 3354. A normal form with larger numbers than the written size takes no answer away.
#[test]
fn a_size_that_is_decided_as_it_is_written_stays_decided() {
    let scale = |k: i64, d: Dim| Dim::Scale(k, Box::new(d));
    let huge = |d: Dim| scale(-(1 << 61), scale(1 << 31, scale(-(1 << 61), d)));
    let zero = scale(1 << 40, v("V")).modulo(2).unwrap();
    let d = add(v("T"), add(zero, huge(v("T")).floor_div(3).unwrap()));
    for max in [0, 1] {
        let mut g = AirBuilder::new();
        let mut yields = known(&mut g, &[], &[range("T", 0, max)]);
        yields.push(weight(&mut g, f(&[v("T")]), 0));
        yields.push(weight(&mut g, f(std::slice::from_ref(&d)), 1));
        let root = g.region(&[], &yields);
        assert_eq!(g.validate(root), Ok(()), "{max}");
    }
}

/// Lines 3351, 3352. A slot gives a length without a range the size of one that has a range.
/// So a number of elements with it is decided, also through more than one slot.
#[test]
fn a_size_is_as_bounded_as_the_others_in_its_slot() {
    let parity = |name: &str| v(name).modulo(2).unwrap();
    for (slots, n, bounded) in [
        (vec![vec![v("V"), parity("T")]], parity("T"), true),
        (
            vec![vec![v("V"), parity("U")], vec![parity("U"), parity("T")]],
            parity("T"),
            true,
        ),
        (vec![vec![v("W"), parity("T")]], parity("T"), false),
    ] {
        let mut g = AirBuilder::new();
        let mut yields = known(&mut g, &slots, &[range("V", 0, 5)]);
        let x = weight(&mut g, f(std::slice::from_ref(&n)), 0);
        yields.push(new(&mut g, "reshape", f(&[n.clone(), n]), 0, &[x]));
        let root = g.region(&[], &yields);
        let expected = match bounded {
            true => Ok(()),
            false => Err(Error::Invalid("ElementCount")),
        };
        assert_eq!(g.validate(root), expected, "{slots:?}");
    }
}

/// Lines 3351, 3382. Two lengths that a slot makes the same are the same in every size. So an
/// easy question stays easy, also where the range is large and a size names them twice, and
/// where one place has another spelling of the size than the other places.
#[test]
fn equal_lengths_are_equal_inside_of_other_sizes() {
    let area = || area(range("T", 2, 8_388_610), range("T", 2, 8_388_610));
    let over = |d: Dim, k: i64| d.floor_div(k).unwrap();
    let less = Dim::Scale(-1, Box::new(over(area(), 6)));
    let zero = add(over(over(area(), 3), 2), less);
    let twice = Dim::Scale(2, Box::new(v("U")));
    for to in [twice.clone(), add(zero, twice)] {
        let mut g = AirBuilder::new();
        let slots = [vec![v("T"), v("U")], vec![v("U"), v("V")]];
        let mut yields = known(&mut g, &slots, &[range("T", 2, 8_388_610)]);
        let x = weight(&mut g, f(&[v("U"), v("T")]), 0);
        let y = weight(&mut g, f(&[v("V"), v("U")]), 1);
        yields.push(new(&mut g, "reshape", f(&[v("U"), v("U")]), 0, &[x]));
        let two = new(&mut g, "broadcast", f(&[v("V"), v("U"), lit(2)]), 4, &[y]);
        yields.push(new(&mut g, "reshape", f(&[to, v("V")]), 0, &[two]));
        yields.push(weight(&mut g, f(&[Dim::Scale(2, Box::new(v("U")))]), 2));
        let root = g.region(&[], &yields);
        assert_eq!(g.validate(root), Ok(()));
    }
}

/// Lines 3351, 3382. A slot gives another name to a size, and one row needs it. A row that is
/// right without this name stays right.
#[test]
fn another_name_for_a_size_takes_no_answer_away() {
    let twice = |name: &str| Dim::Scale(2, Box::new(v(name)));
    let sum = |name: &str| add(v(name), v(name));
    let two: [&dyn Fn(&str) -> Dim; 2] = [&twice, &sum];
    for (from, to) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let mut g = AirBuilder::new();
        let slots = [
            vec![v("V"), twice("U")],
            vec![add(v("U"), lit(2)), twice("T")],
        ];
        let mut yields = known(&mut g, &slots, &[]);
        let x = weight(&mut g, f(&[v("V")]), 0);
        let y = weight(&mut g, f(&[twice("U")]), 1);
        yields.push(new(&mut g, "add", f(&[v("V")]), 0, &[x, y]));
        let z = weight(&mut g, f(&[two[from]("U"), v("T")]), 2);
        yields.push(new(&mut g, "reshape", f(&[two[to]("T"), v("U")]), 0, &[z]));
        let root = g.region(&[], &yields);
        assert_eq!(g.validate(root), Ok(()), "{from} {to}");
    }
}
