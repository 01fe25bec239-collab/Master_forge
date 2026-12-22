//! An input or weight slot holds one given value, so every read of it in a design
//! has the element type, the rank and the sizes of this value. A symbol means one
//! length in the whole design. The rule collects all sizes of a slot before it
//! compares any, so the order of the reads has no effect. It refuses what no
//! choice of lengths can meet. What it cannot decide stays accepted.
use crate::validate::Ranges;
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
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Form<'a> {
    terms: BTreeMap<Term<'a>, i128>,
    constant: i128,
}
/// No answer: a number is too large, or the work has no end in sight.
struct Undecided;
type Decided<T> = std::result::Result<T, Undecided>;

/// Every number here also has a negative.
fn number(n: Option<i128>) -> Decided<i128> {
    n.filter(|&n| n != i128::MIN).ok_or(Undecided)
}
fn times(a: i128, b: i128) -> Decided<i128> {
    number(a.checked_mul(b))
}
fn plus(a: i128, b: i128) -> Decided<i128> {
    number(a.checked_add(b))
}
fn common(a: i128, b: i128) -> i128 {
    if b == 0 { a.abs() } else { common(b, a % b) }
}
impl<'a> Form<'a> {
    fn term(&mut self, term: Term<'a>, factor: i128) -> Decided<()> {
        let sum = plus(self.terms.get(&term).copied().unwrap_or(0), factor)?;
        if sum == 0 {
            self.terms.remove(&term);
        } else {
            self.terms.insert(term, sum);
        }
        Ok(())
    }
    /// Add another form, so many times.
    fn add(&mut self, other: &Self, factor: i128) -> Decided<()> {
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
    fn spend(&mut self, n: usize) -> Decided<()> {
        self.fuel = self.fuel.saturating_sub(1 + n);
        self.go_on()
    }
    /// Without fuel there is no answer at all, not only none for one size.
    fn go_on(&self) -> Decided<()> {
        if self.fuel == 0 {
            return Err(Undecided);
        }
        Ok(())
    }
    fn add(&mut self, d: &'a Dim, factor: i128, out: &mut Form<'a>) -> Decided<()> {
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
    fn symbol(&mut self, name: &'a str, factor: i128, out: &mut Form<'a>) -> Decided<()> {
        let Some(n) = self.value(name) else {
            return out.term(Term::Symbol(name), factor);
        };
        out.constant = plus(out.constant, times(n, factor)?)?;
        Ok(())
    }
    fn form(&mut self, d: &'a Dim) -> Decided<Form<'a>> {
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
    fn bounds(&mut self, term: Term<'a>) -> Decided<(i128, i128)> {
        Ok(match term {
            Term::Symbol(name) => self.length(name),
            Term::Product(a, b) => {
                let (a, b) = (self.length(a), self.length(b));
                (times(a.0, b.0)?, times(a.1, b.1)?)
            }
            Term::Other(d) => {
                let (Dim::FloorDiv(a, k) | Dim::Mod(a, k)) = d else {
                    return Err(Undecided);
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
    fn span(&mut self, form: &Form<'a>) -> Decided<(i128, i128)> {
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
    fn possible(&mut self, form: &mut Form<'a>) -> Decided<bool> {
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
    fn solve(&mut self, sets: &[BTreeSet<&'a Dim>]) -> Decided<bool> {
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
                    forms.extend(self.form(d).ok());
                    self.go_on()?
                }
                forms.sort_by_cached_key(|form| (form.terms.len(), form.clone()));
                let mut forms = forms.into_iter();
                let Some(first) = forms.next() else { continue };
                if self.span(&first).is_ok_and(|(_, max)| max < 0) {
                    return Ok(false);
                }
                for mut form in forms {
                    if self.span(&form).is_ok_and(|(_, max)| max < 0) {
                        return Ok(false);
                    }
                    if form.add(&first, -1).is_err() {
                        continue;
                    }
                    if !self.possible(&mut form).unwrap_or(true) {
                        return Ok(false);
                    }
                    equations.insert((form.terms.len(), form));
                }
            }
            // Each row gives one term, its last, by the terms before it.
            let mut rows = BTreeMap::<Term, Form>::new();
            for (_, mut form) in equations {
                if self.reduce(&mut form, &rows).is_err() {
                    self.go_on()?;
                    continue;
                }
                if !self.possible(&mut form).unwrap_or(true) {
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
                if self.reduce(&mut form, &rows).is_err() {
                    self.go_on()?;
                    continue;
                }
                if !self.possible(&mut form).unwrap_or(true) {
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
    fn reduce(&mut self, form: &mut Form<'a>, rows: &BTreeMap<Term<'a>, Form<'a>>) -> Decided<()> {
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

impl AirBuilder {
    pub(crate) fn check_slots(&self, ranges: &Ranges) -> Result<(), Error> {
        let refused = Err(Error::Invalid(
            "an input or weight slot holds one value, read it with one type or use another slot",
        ));
        let mut seen = std::collections::HashSet::new();
        // The first type of each slot and all that it has for each of its sizes.
        let mut slots = BTreeMap::<_, (&Type, Vec<BTreeSet<&Dim>>)>::new();
        for row in &self.rows {
            let Kind::Op(op) = &row.kind else { continue };
            let name = op.def.name.as_str();
            // The original profile uses word two for named instances.
            let slot = (name, op.words);
            if op.external || !matches!(name, "input" | "weight") || !seen.insert((slot, &op.ty)) {
                continue;
            }
            let mut dims = vec![];
            sizes(&op.ty, &mut dims);
            match slots.entry(slot) {
                Entry::Vacant(place) => {
                    let dims = dims.into_iter().map(|d| [d].into()).collect();
                    place.insert((&op.ty, dims));
                }
                Entry::Occupied(mut place) => {
                    let (first, sets) = place.get_mut();
                    if !alike(first, &op.ty) {
                        return refused;
                    }
                    for (set, d) in sets.iter_mut().zip(dims) {
                        set.insert(d);
                    }
                }
            }
        }
        let sets = slots.into_values().flat_map(|(_, sets)| sets);
        let sets: Vec<_> = sets.filter(|set| set.len() > 1).collect();
        let mut solver = Solver {
            ranges,
            known: BTreeMap::new(),
            fuel: 1 << 22,
        };
        if solver.solve(&sets).unwrap_or(true) {
            return Ok(());
        }
        refused
    }
}
