//! An input or weight slot holds one given value, so every read of it in a design
//! has the element type, the rank and the sizes of this value. A symbol means one
//! length in the whole design. The rule collects all sizes of a slot before it
//! compares any, so the order of the reads has no effect. Plain lengths are
//! compared first. Then the declared ranges of the reads have to meet, and last
//! the sizes with symbols are solved: first by linear equations and ranges, which
//! refuse most mistakes, and then exactly. Some lengths have to fit, and they are
//! put in once more. What needs more work than the limit has no answer and is
//! refused too.
use crate::lengths::{Answer, Need, Sizes, fit};
use crate::validate::{Declared, Plain, Ranges};
use crate::*;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

/// A floor belongs to the lowering and a unit has no rule yet, so neither says
/// anything about the value. The two forms of rank zero hold the same one.
fn array(ty: &Type) -> Option<(DType, &[Dim])> {
    match ty {
        Type::Tensor(p, dims) => Some((p.requested, dims)),
        Type::Scalar(p) => Some((p.requested, &[])),
        _ => None,
    }
}
/// Whether the types agree in everything but their sizes.
fn alike(a: &Type, b: &Type) -> bool {
    if let (Some((p, x)), Some((q, y))) = (array(a), array(b)) {
        return p == q && x.len() == y.len();
    }
    match (a, b) {
        (Type::Tuple(x), Type::Tuple(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| alike(a, b))
        }
        (Type::Set(a), Type::Set(b)) | (Type::Dist(a), Type::Dist(b)) => alike(a, b),
        _ => a == b,
    }
}
fn sizes<'a>(ty: &'a Type, out: &mut Vec<&'a Dim>) {
    match ty {
        Type::Tuple(parts) => parts.iter().for_each(|ty| sizes(ty, out)),
        Type::Set(ty) | Type::Dist(ty) => sizes(ty, out),
        _ => out.extend(array(ty).map_or(&[][..], |(_, dims)| dims)),
    }
}

/// A part of a size that has no value yet.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Term<'a> {
    Symbol(&'a str),
    /// The names are in order.
    Product(&'a str, &'a str),
    /// A quotient or a remainder.
    Other(&'a Dim),
}
/// A sum of terms, each with its factor, and a constant.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Sum<T> {
    pub terms: BTreeMap<T, i128>,
    pub constant: i128,
}
type Form<'a> = Sum<Term<'a>>;
impl<T> Default for Sum<T> {
    fn default() -> Self {
        let (terms, constant) = Default::default();
        Self { terms, constant }
    }
}

/// Every number here also has a negative.
pub(crate) fn number(n: Option<i128>) -> Result<i128, Error> {
    n.filter(|&n| n != i128::MIN).ok_or(Error::Limit)
}
pub(crate) fn times(a: i128, b: i128) -> Result<i128, Error> {
    number(a.checked_mul(b))
}
pub(crate) fn plus(a: i128, b: i128) -> Result<i128, Error> {
    number(a.checked_add(b))
}
pub(crate) fn common(a: i128, b: i128) -> i128 {
    if b == 0 { a.abs() } else { common(b, a % b) }
}
impl<T: Ord + Copy> Sum<T> {
    pub fn term(&mut self, term: T, factor: i128) -> Result<(), Error> {
        let sum = plus(self.terms.get(&term).copied().unwrap_or(0), factor)?;
        if sum == 0 {
            self.terms.remove(&term);
        } else {
            self.terms.insert(term, sum);
        }
        Ok(())
    }
    /// Add another form, so many times.
    pub fn add(&mut self, other: &Self, factor: i128) -> Result<(), Error> {
        self.constant = plus(self.constant, times(other.constant, factor)?)?;
        for (&term, &n) in &other.terms {
            self.term(term, times(n, factor)?)?
        }
        Ok(())
    }
    /// Whether whole numbers can make this form zero, by their common factor.
    /// Takes this factor out.
    fn whole(&mut self) -> bool {
        let factor = self.terms.values().fold(0, |a, &b| common(a, b));
        if factor == 0 {
            return self.constant == 0;
        }
        if self.constant % factor != 0 {
            return false;
        }
        self.constant /= factor;
        self.terms.values_mut().for_each(|n| *n /= factor);
        true
    }
}

struct Solver<'a> {
    ranges: &'a Ranges,
    known: BTreeMap<&'a str, i128>,
    /// Choice of fuel, in terms. Real designs need a tiny part of it.
    fuel: usize,
}
impl<'a> Solver<'a> {
    fn spend(&mut self, n: usize) -> Result<(), Error> {
        self.fuel = self.fuel.checked_sub(1 + n).ok_or(Error::Limit)?;
        Ok(())
    }
    fn add(&mut self, d: &'a Dim, factor: i128, out: &mut Form<'a>) -> Result<(), Error> {
        self.spend(0)?;
        match d {
            Dim::Lit(n) => out.constant = plus(out.constant, times((*n).into(), factor)?)?,
            Dim::Var(name) => self.symbol(name, factor, out)?,
            Dim::Add(a, b) => {
                self.add(a, factor, out)?;
                self.add(b, factor, out)?
            }
            Dim::Scale(n, a) => self.add(a, times(factor, (*n).into())?, out)?,
            Dim::Product(a, b) => match (self.value(&a.name), self.value(&b.name)) {
                (Some(n), _) => self.symbol(&b.name, times(factor, n)?, out)?,
                (_, Some(n)) => self.symbol(&a.name, times(factor, n)?, out)?,
                _ => {
                    let (a, b) = (a.name.as_str(), b.name.as_str());
                    out.term(Term::Product(a.min(b), a.max(b)), factor)?
                }
            },
            Dim::FloorDiv(a, k) if k.get() == 1 => self.add(a, factor, out)?,
            Dim::FloorDiv(a, k) | Dim::Mod(a, k) => {
                let k = i128::from(k.get());
                let mut inner = Form::default();
                self.add(a, 1, &mut inner)?;
                if !inner.terms.is_empty() {
                    return out.term(Term::Other(d), factor);
                }
                let value = match d {
                    Dim::Mod(..) => inner.constant.rem_euclid(k),
                    _ => inner.constant.div_euclid(k),
                };
                out.constant = plus(out.constant, times(value, factor)?)?
            }
        }
        Ok(())
    }
    fn symbol(&mut self, name: &'a str, factor: i128, out: &mut Form<'a>) -> Result<(), Error> {
        let Some(n) = self.value(name) else {
            return out.term(Term::Symbol(name), factor);
        };
        out.constant = plus(out.constant, times(n, factor)?)?;
        Ok(())
    }
    fn form(&mut self, d: &'a Dim) -> Result<Form<'a>, Error> {
        let mut form = Form::default();
        self.add(d, 1, &mut form)?;
        Ok(form)
    }
    fn value(&self, name: &str) -> Option<i128> {
        self.known.get(name).copied()
    }
    fn length(&self, name: &str) -> (i128, i128) {
        let (min, max) = self.ranges.get(name).copied().unwrap_or((0, u32::MAX));
        self.value(name)
            .map_or((min.into(), max.into()), |n| (n, n))
    }
    /// The least and the greatest value of a term.
    fn bounds(&mut self, term: Term<'a>) -> Result<(i128, i128), Error> {
        Ok(match term {
            Term::Symbol(name) => self.length(name),
            Term::Product(a, b) => {
                let (a, b) = (self.length(a), self.length(b));
                (times(a.0, b.0)?, times(a.1, b.1)?)
            }
            Term::Other(d) => {
                let (Dim::FloorDiv(a, k) | Dim::Mod(a, k)) = d else {
                    return Err(Error::Limit);
                };
                let k = i128::from(k.get());
                let inner = self.form(a)?;
                let (min, max) = self.span(&inner)?;
                match d {
                    Dim::FloorDiv(..) => (min.div_euclid(k), max.div_euclid(k)),
                    _ if min.div_euclid(k) == max.div_euclid(k) => {
                        (min.rem_euclid(k), max.rem_euclid(k))
                    }
                    _ => (0, k - 1),
                }
            }
        })
    }
    fn span(&mut self, form: &Form<'a>) -> Result<(i128, i128), Error> {
        let (mut min, mut max) = (form.constant, form.constant);
        for (&term, &n) in &form.terms {
            self.spend(0)?;
            let (a, b) = self.bounds(term)?;
            let (a, b) = (times(a, n)?, times(b, n)?);
            (min, max) = (plus(min, a.min(b))?, plus(max, a.max(b))?);
        }
        Ok((min, max))
    }
    /// Whether this form can be zero, as far as it says so alone.
    fn possible(&mut self, form: &mut Form<'a>) -> Result<bool, Error> {
        if !form.whole() {
            return Ok(false);
        }
        let (min, max) = self.span(form)?;
        Ok(min <= 0 && max >= 0)
    }
    /// Whether some lengths may give each of these sets one size. All sizes of a
    /// set are equal, which is a system of linear equations in the terms. Its
    /// reduced form says which symbols have a value, and with these the products,
    /// quotients and remainders become linear one after the other.
    fn solve(&mut self, sets: &BTreeSet<BTreeSet<&'a Dim>>) -> Result<bool, Error> {
        for (name, (min, max)) in self.ranges {
            if min == max {
                self.known.insert(name, (*min).into());
            }
        }
        loop {
            let mut equations = BTreeSet::new();
            for set in sets {
                let mut forms = vec![];
                for d in set {
                    forms.push(self.form(d)?)
                }
                forms.sort_by_cached_key(|form| (form.terms.len(), form.clone()));
                let mut forms = forms.into_iter();
                let Some(first) = forms.next() else { continue };
                if self.span(&first)?.1 < 0 {
                    return Ok(false);
                }
                for mut form in forms {
                    if self.span(&form)?.1 < 0 {
                        return Ok(false);
                    }
                    form.add(&first, -1)?;
                    if !self.possible(&mut form)? {
                        return Ok(false);
                    }
                    equations.insert((form.terms.len(), form));
                }
            }
            // Each row gives one term, its last, by the terms before it.
            let mut rows = BTreeMap::<Term, Form>::new();
            for (_, mut form) in equations {
                self.reduce(&mut form, &rows)?;
                if !self.possible(&mut form)? {
                    return Ok(false);
                }
                if let Some((&last, _)) = form.terms.last_key_value() {
                    rows.insert(last, form);
                }
            }
            let before = self.known.len();
            // From the first term on, so each row before is complete.
            for term in rows.keys().copied().collect::<Vec<_>>() {
                let Some(mut form) = rows.remove(&term) else {
                    continue;
                };
                self.reduce(&mut form, &rows)?;
                if !self.possible(&mut form)? {
                    return Ok(false);
                }
                if let (Term::Symbol(name), 1) = (term, form.terms.len()) {
                    // The factor is one or minus one, and the range holds it.
                    self.known.insert(name, -form.constant * form.terms[&term]);
                }
                rows.insert(term, form);
            }
            if self.known.len() == before {
                return Ok(true);
            }
        }
    }
    /// Take out every term that a row gives.
    fn reduce(
        &mut self,
        form: &mut Form<'a>,
        rows: &BTreeMap<Term<'a>, Form<'a>>,
    ) -> Result<(), Error> {
        // A row has only earlier terms beside its own, so this comes to an end.
        while let Some((&term, &n)) = form
            .terms
            .iter()
            .rev()
            .find(|(term, _)| rows.contains_key(term))
        {
            let row = &rows[&term];
            self.spend(form.terms.len() + row.terms.len())?;
            let m = row.terms[&term];
            let factor = common(n, m);
            let mut next = Form::default();
            next.add(form, m / factor)?;
            next.add(row, -n / factor)?;
            *form = next;
        }
        Ok(())
    }
}

/// The rule on the sizes with symbols.
pub(crate) fn solve(sets: BTreeSet<BTreeSet<&Dim>>, ranges: &Ranges) -> Result<(), Error> {
    let mut solver = Solver {
        ranges,
        known: BTreeMap::new(),
        fuel: 1 << 22,
    };
    let several = sets.iter().filter(|set| set.len() > 1).cloned().collect();
    if !solver.solve(&several)? {
        return Err(refused());
    }
    let sets = sets.into_iter().map(|set| Sizes::from(0, set)).collect();
    let refusal = Error::Invalid(
        "no lengths give each input and weight slot one possible size, change a size or use another slot",
    );
    fit(&sets, None, ranges, &mut (1 << 22))
        .or(refusal)
        .map(drop)
}
fn refused() -> Error {
    Error::Invalid(
        "an input or weight slot holds one value, read it with one type or use another slot",
    )
}
/// The slot that an operation reads and the type it expects there.
fn slot(row: &Row) -> Option<((&str, [u32; 2]), &Type)> {
    let Kind::Op(op) = &row.kind else { return None };
    let name = op.def.name.as_str();
    // The original profile uses word two for named instances.
    let given = !op.external && matches!(name, "input" | "weight");
    given.then_some(((name, op.words), &op.ty))
}

/// All that one design asks of its lengths, so that one run may have them (3351, 3471,
/// 4344, 4345). Every check of lengths starts here, for one design and for several.
pub(crate) struct Conditions<'a> {
    /// Its sizes. Each is from zero to the greatest `u64`, and they name the ranges.
    pub dims: Vec<&'a Dim>,
    /// The sizes that a slot makes equal.
    pub slots: Result<BTreeSet<BTreeSet<&'a Dim>>, Error>,
    /// What its operations and arrays need besides.
    pub needs: BTreeSet<Need<'a>>,
}

impl AirBuilder {
    pub(crate) fn conditions(&self) -> Conditions<'_> {
        Conditions {
            dims: self.dims(),
            slots: self.slot_sizes(),
            needs: self.needs(),
        }
    }
    /// The different sizes that belong together, each such set once, also a set of
    /// one size that is not a number. The types agree in all else, and no two of
    /// these sizes are different numbers.
    pub(crate) fn slot_sizes(&self) -> Result<BTreeSet<BTreeSet<&Dim>>, Error> {
        let mut seen = std::collections::HashSet::new();
        // The first type of each slot and all that it has for each of its sizes.
        let mut slots = BTreeMap::<_, (&Type, Vec<BTreeSet<&Dim>>)>::new();
        for (slot, ty) in self.rows.iter().filter_map(slot) {
            if !seen.insert((slot, ty)) {
                continue;
            }
            let mut dims = vec![];
            sizes(ty, &mut dims);
            match slots.entry(slot) {
                Entry::Vacant(place) => {
                    let dims = dims.into_iter().map(|d| [d].into()).collect();
                    place.insert((ty, dims));
                }
                Entry::Occupied(mut place) => {
                    let (first, sets) = place.get_mut();
                    if !alike(first, ty) {
                        return Err(refused());
                    }
                    for (set, d) in sets.iter_mut().zip(dims) {
                        set.insert(d);
                    }
                }
            }
        }
        let sets = slots.into_values().flat_map(|(_, sets)| sets);
        let sets: BTreeSet<_> = sets
            .filter(|set| !matches!(set.first(), Some(Dim::Var(_) | Dim::Lit(_)) if set.len() == 1))
            .collect();
        for set in &sets {
            let mut length = None;
            for d in set {
                if let Some(n) = d.extent(&Default::default())?
                    && *length.get_or_insert(n) != n
                {
                    return Err(refused());
                }
            }
        }
        Ok(sets)
    }
    /// Lines 3351, 3471. Whether some lengths within the declared ranges give each
    /// slot one size and every array a possible one, and leave no axis empty that an
    /// operation needs. All of it together, as one run has one set of lengths. All
    /// rules on the slots hold.
    pub(crate) fn check_lengths(&self) -> Result<(), Error> {
        self.either(Self::check_plain_lengths)
    }
    fn check_plain_lengths(plain: &Plain) -> Result<(), Error> {
        let declared = Declared::new(plain);
        let domain = declared.domain();
        // The equal sizes have passed alone.
        if domain.needs.is_empty() && domain.limits.iter().all(|set| set.len() > 1) {
            return Ok(());
        }
        let possible = |kinds: usize| domain.possible(kinds, &mut (1 << 22));
        match possible(Need::ALL) {
            Answer::Yes(()) => return Ok(()),
            Answer::No => (),
            Answer::Unknown => return Err(Error::Limit),
        }
        // The first kind that is not possible with the ones before it. Each has the
        // refusal of a design with numbers only.
        let size = Error::Invalid(
            "no lengths within the declared ranges give every array possible sizes, change a size or a range",
        );
        let kinds = [
            (0, size),
            (1, Error::Invalid("EmptyAxis")),
            (2, crate::ports::MARKER),
        ];
        for (kind, refusal) in kinds {
            possible(kind).or(refusal)?
        }
        Err(Error::Limit)
    }
    fn needs(&self) -> BTreeSet<Need<'_>> {
        let mut needs = BTreeSet::new();
        let mut types = vec![];
        for row in &self.rows {
            types.extend(row.types());
            let steps = row
                .steps()
                .map(|steps| Need::Most(u64::MAX / 4, vec![steps]));
            needs.extend(steps);
            let Kind::Op(op) = &row.kind else { continue };
            if let Type::Tensor(_, dims) = &op.ty
                && let [d] = &dims[..]
                && op.ty == Type::f32([d.clone()])
                && !crate::ports::marker(&op.ty)
            {
                needs.insert(Need::Not(d, u32::MAX.into()));
            }
            if let Some(&x) = row.links.get(row.regions)
                && let Kind::Op(from) = &self.rows[x].kind
            {
                let axes = crate::tensor::occupied(op, &from.ty);
                needs.extend(axes.into_iter().map(Need::Some))
            }
        }
        while let Some(ty) = types.pop() {
            match ty {
                Type::Tuple(parts) => types.extend(parts),
                Type::State(ty) | Type::Set(ty) | Type::Dist(ty) => types.push(ty),
                Type::Tensor(p, dims) => {
                    let Ok(element) = p.selected() else { continue };
                    let mut number = u128::from(element.bits()).div_ceil(8);
                    let mut open = vec![];
                    for d in dims {
                        match d.extent(&Default::default()) {
                            Ok(Some(n)) => number = number.saturating_mul(n.into()),
                            _ => open.push(d),
                        }
                    }
                    if let Some(most) = u128::from(u64::MAX).checked_div(number) {
                        open.sort_unstable();
                        needs.insert(Need::Most(most as u64, open));
                    }
                }
                _ => (),
            }
        }
        needs
    }
    /// Whether the unread rows contradict the slots of a design with these rows. All
    /// other rules hold for them already. This accepts nothing: what an unread row
    /// says about a symbol may also make the question easier.
    pub(crate) fn check_unread(&self, design: Vec<usize>, unread: Vec<usize>) -> Result<(), Error> {
        if unread.is_empty() {
            return Ok(());
        }
        let (live, _) = self.reachable(design.clone())?;
        let (unread_rows, _) = self.reachable(unread.clone())?;
        let (all, _) = self.reachable([design, unread].concat())?;
        let all = Plain::new(&all);
        let sizes = all.graph().slot_sizes()?;
        let mut ranges = live.ranges()?;
        let plain = Plain::new(&unread_rows);
        let declared = Declared::new(&plain);
        for (_, ty) in unread_rows.rows.iter().filter_map(slot) {
            ty.check(false, &mut ranges, &declared)?
        }
        // The other unread rows tell more about a symbol only where they agree.
        for (name, (min, max)) in unread_rows.ranges()? {
            let range = ranges.entry(name).or_insert((min, max));
            let both = (min.max(range.0), max.min(range.1));
            if both.0 <= both.1 {
                *range = both
            }
        }
        solve(sizes, &ranges)
    }
}
