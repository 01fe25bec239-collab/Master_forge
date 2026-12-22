//! An input or weight slot holds one given value, so every read of it has the
//! element type, the rank and the sizes of this value. Two sizes with symbols
//! fit if some length makes them equal. A symbol means one length in the whole
//! graph. What this cannot decide stays accepted.
use crate::types::Affine;
use crate::*;
use std::collections::{BTreeMap, HashMap, HashSet, hash_map::Entry};

type Pair<'a> = (&'a Dim, &'a Dim);

/// A floor belongs to the lowering and a unit has no rule yet, so neither says
/// anything about the value. The two forms of rank zero hold the same one.
fn array(ty: &Type) -> Option<(DType, &[Dim])> {
    match ty {
        Type::Tensor(p, dims) => Some((p.requested, dims)),
        Type::Scalar(p) => Some((p.requested, &[])),
        _ => None,
    }
}
/// Whether the types agree in everything but their sizes, which go to `out`.
fn alike<'a>(a: &'a Type, b: &'a Type, out: &mut Vec<Pair<'a>>) -> bool {
    if let (Some((p, x)), Some((q, y))) = (array(a), array(b)) {
        out.extend(x.iter().zip(y));
        return p == q && x.len() == y.len();
    }
    match (a, b) {
        (Type::Tuple(x), Type::Tuple(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| alike(a, b, out))
        }
        (Type::Set(a), Type::Set(b)) | (Type::Dist(a), Type::Dist(b)) => alike(a, b, out),
        _ => a == b,
    }
}
/// The first size minus the second. `None` is a form without an answer here.
fn difference<'a>((a, b): Pair<'a>, known: &BTreeMap<String, u32>) -> Option<Affine<'a>> {
    let mut form = Affine::default();
    let done = form.add(a, 1, known) == Ok(true) && form.add(b, -1, known) == Ok(true);
    done.then_some(form)
}
/// Whether the known lengths, and those that follow from them, fit all pairs.
fn solvable(pairs: &[Pair]) -> bool {
    let mut known = BTreeMap::new();
    // The pairs that wait for one of two open symbols.
    let mut waiting = HashMap::<&str, Vec<usize>>::new();
    let mut todo: Vec<usize> = (0..pairs.len()).collect();
    while let Some(i) = todo.pop() {
        let Some(form) = difference(pairs[i], &known) else {
            continue;
        };
        let mut open = form.coefficients.iter();
        match (open.next(), open.next()) {
            (None, _) if form.constant != 0 => return false,
            (None, _) => (),
            (Some((name, factor)), None) => {
                let whole = form.constant.checked_rem(*factor) == Some(0);
                let length = form.constant.checked_div(*factor).filter(|_| whole);
                let length = length.and_then(i128::checked_neg);
                let Some(length) = length.and_then(|n| u32::try_from(n).ok()) else {
                    return false;
                };
                known.insert(name.to_string(), length);
                todo.extend(waiting.remove(name).unwrap_or_default())
            }
            (Some((a, _)), Some((b, _))) => {
                for name in [a, b] {
                    waiting.entry(name).or_default().push(i)
                }
            }
        }
    }
    // A product or a remainder may have a value now.
    pairs.iter().all(|&pair| {
        difference(pair, &known)
            .is_none_or(|form| !form.coefficients.is_empty() || form.constant == 0)
    })
}

impl AirBuilder {
    pub(crate) fn check_slots(&self) -> Result<(), Error> {
        let mut seen = HashSet::new();
        // The first type of each slot and, for each of its sizes, one to compare with.
        let mut slots = HashMap::new();
        let mut pairs = vec![];
        let mut fit = true;
        for row in &self.rows {
            let Kind::Op(op) = &row.kind else { continue };
            let name = op.def.name.as_str();
            // The original profile uses word two for named instances.
            let slot = (name, op.words);
            if op.external || !matches!(name, "input" | "weight") || !seen.insert((slot, &op.ty)) {
                continue;
            }
            match slots.entry(slot) {
                Entry::Vacant(place) => {
                    place.insert((&op.ty, vec![]));
                }
                Entry::Occupied(mut place) => {
                    let (first, sizes) = place.get_mut();
                    let start = pairs.len();
                    fit &= alike(first, &op.ty, &mut pairs);
                    for (i, pair) in pairs[start..].iter_mut().enumerate() {
                        if sizes.len() == i {
                            sizes.push(pair.0)
                        }
                        pair.0 = sizes[i];
                        // A size without an answer gives way to a better one.
                        if difference((pair.0, pair.0), &BTreeMap::new()).is_none() {
                            sizes[i] = pair.1
                        }
                    }
                }
            }
        }
        if fit && solvable(&pairs) {
            return Ok(());
        }
        Err(Error::Invalid(
            "an input or weight slot holds one value, read it with one type or use another slot",
        ))
    }
}
