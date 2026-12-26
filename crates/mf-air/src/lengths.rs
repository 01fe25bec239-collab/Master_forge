//! Whether some lengths fit. Sizes are sums, multiples, quotients and remainders by
//! a positive number, and products of lengths with a finite range. Without
//! products this is a system of linear rules over whole numbers (3351). It is
//! decided by taking out one unknown after the other. A product is enclosed by
//! linear rules, and its ranges are split until it is exact (3352). If that does
//! not end and only a few lengths are possible, they are tried one by one.
//! The byte count of an array only has a greatest value, so it is a condition that
//! some lengths may break, and then the sizes are split there.
//!
//! The answer yes comes with lengths, and these are put into the sizes again. Within
//! the search, `Error::Limit` says that the work ended first. Every question that is
//! asked from outside has an `Answer`.
use crate::graph::{first, join};
use crate::slots::{Sum, common, plus, times};
use crate::validate::Ranges;
use crate::{Dim, Error};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Line 3354. The answer to a question about lengths: a proof, a refutation, or no
/// answer within the limit of work. The last one is neither of the others, so each
/// reader says what it does with all three.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) enum Answer<T = ()> {
    Yes(T),
    No,
    Unknown,
}
impl<T> Answer<T> {
    fn found(found: Result<Option<T>, Error>) -> Self {
        match found {
            Ok(Some(found)) => Self::Yes(found),
            Ok(None) => Self::No,
            Err(_) => Self::Unknown,
        }
    }
    /// For a decision that needs a proof. A wrong one has this refusal, and one without
    /// an answer that of the limit.
    pub fn or(self, refusal: Error) -> Result<T, Error> {
        match self {
            Self::Yes(found) => Ok(found),
            Self::No => Err(refusal),
            Self::Unknown => Err(Error::Limit),
        }
    }
}
impl Answer {
    /// Of a rule that needs no lengths.
    pub fn plain(yes: bool) -> Self {
        if yes { Self::Yes(()) } else { Self::No }
    }
    /// One that is wrong decides, whatever is not known about the others.
    pub fn all(answers: impl IntoIterator<Item = Self>) -> Self {
        let mut all = Self::Yes(());
        for answer in answers {
            match answer {
                Self::Yes(()) => (),
                Self::No => return Self::No,
                Self::Unknown => all = Self::Unknown,
            }
        }
        all
    }
    /// One that is proven decides.
    pub fn any(answers: impl IntoIterator<Item = Self>) -> Self {
        let mut any = Self::No;
        for answer in answers {
            match answer {
                Self::Yes(()) => return Self::Yes(()),
                Self::No => (),
                Self::Unknown => any = Self::Unknown,
            }
        }
        any
    }
}

/// The unknowns are numbered.
type Form = Sum<usize>;
type Values = BTreeMap<usize, i128>;

/// The sum of these terms is in this range. The factors have no common divisor
/// and the first one is positive, so equal rules have equal terms.
#[derive(Clone)]
struct Rule {
    terms: Vec<(usize, i128)>,
    min: Option<i128>,
    max: Option<i128>,
}
impl Rule {
    fn form(&self) -> Form {
        Form {
            terms: self.terms.iter().copied().collect(),
            constant: 0,
        }
    }
}
fn below(a: i128, b: i128) -> i128 {
    a.div_euclid(b)
}
fn above(a: i128, b: i128) -> i128 {
    -(-a).div_euclid(b)
}

#[derive(Clone, Default)]
struct System {
    rules: BTreeMap<usize, Rule>,
    next: usize,
    by_terms: HashMap<Vec<(usize, i128)>, usize>,
    /// The rules that each unknown stands in.
    uses: BTreeMap<usize, BTreeSet<usize>>,
    /// The unknowns by the number of their rules.
    order: BTreeSet<(usize, usize)>,
    /// The rules that leave one value.
    equal: BTreeSet<usize>,
}
impl System {
    fn reorder(&mut self, unknown: usize, rule: usize, there: bool) {
        let uses = self.uses.entry(unknown).or_default();
        self.order.remove(&(uses.len(), unknown));
        if there {
            uses.insert(rule);
        } else {
            uses.remove(&rule);
        }
        if uses.is_empty() {
            self.uses.remove(&unknown);
        } else {
            self.order.insert((uses.len(), unknown));
        }
    }
    /// Add a rule. The answer says whether some numbers may still meet it.
    fn add(&mut self, form: &Form, min: Option<i128>, max: Option<i128>) -> Result<bool, Error> {
        let less = |n: Option<i128>| n.map(|n| plus(n, -form.constant)).transpose();
        let (mut min, mut max) = (less(min)?, less(max)?);
        let Some((_, first)) = form.terms.first_key_value() else {
            return Ok(min.is_none_or(|n| n <= 0) && max.is_none_or(|n| n >= 0));
        };
        let factor = form.terms.values().fold(0, |a, &b| common(a, b));
        let sign = factor * first.signum();
        if sign < 0 {
            (min, max) = (max.map(|n| -n), min.map(|n| -n))
        }
        let terms: Vec<_> = form.terms.iter().map(|(&t, &n)| (t, n / sign)).collect();
        let (min, max) = (min.map(|n| above(n, factor)), max.map(|n| below(n, factor)));
        let at = match self.by_terms.get(&terms) {
            Some(&at) => at,
            None => {
                let at = self.next;
                self.next += 1;
                for &(unknown, _) in &terms {
                    self.reorder(unknown, at, true)
                }
                self.by_terms.insert(terms.clone(), at);
                let (min, max) = (None, None);
                self.rules.insert(at, Rule { terms, min, max });
                at
            }
        };
        let rule = self.rules.get_mut(&at).ok_or(Error::Limit)?;
        rule.min = rule.min.max(min);
        rule.max = [rule.max, max].into_iter().flatten().min();
        if let (Some(min), Some(max)) = (rule.min, rule.max) {
            if min > max {
                return Ok(false);
            }
            if min == max {
                self.equal.insert(at);
            }
        }
        Ok(true)
    }
    fn remove(&mut self, at: usize) -> Option<Rule> {
        let rule = self.rules.remove(&at)?;
        self.by_terms.remove(&rule.terms);
        self.equal.remove(&at);
        for &(unknown, _) in &rule.terms {
            self.reorder(unknown, at, false)
        }
        Some(rule)
    }
    /// Take out every rule with this unknown.
    fn take(&mut self, unknown: usize) -> Vec<Rule> {
        let uses = self.uses.get(&unknown).cloned().unwrap_or_default();
        uses.into_iter().filter_map(|at| self.remove(at)).collect()
    }
}

/// So many times the unknown is at least, or at most, this.
type Bound = (i128, Form);
/// How to give an unknown its value after all later ones have theirs.
enum Step {
    Equal(usize, Form),
    Between(usize, Vec<Bound>, Vec<Bound>),
}
/// One lower and one upper bound of the same unknown leave room for a number if
/// this form is at least zero, and for a whole one if it is at least the second
/// number. Both numbers fit the common divisor of the form.
struct Pair {
    form: Form,
    real: i128,
    whole: i128,
}

/// The sum with these numbers. An unknown that no rule needs is zero.
fn value(form: &Form, values: &mut Values) -> Result<i128, Error> {
    form.terms.iter().try_fold(form.constant, |sum, (&t, &n)| {
        plus(sum, times(n, *values.entry(t).or_insert(0))?)
    })
}

struct Search {
    unknowns: usize,
    /// Choice of fuel, in terms.
    fuel: usize,
}
/// Choice. A search within a search needs stack.
const DEPTH: usize = 100;
impl Search {
    fn spend(&mut self, n: usize) -> Result<(), Error> {
        self.fuel = self.fuel.checked_sub(1 + n).ok_or(Error::Limit)?;
        Ok(())
    }
    /// Work with at most this part of the fuel.
    fn part<T>(&mut self, part: usize, work: impl FnOnce(&mut Self) -> T) -> T {
        let part = part.min(self.fuel);
        let rest = std::mem::replace(&mut self.fuel, part) - part;
        let out = work(self);
        self.fuel += rest;
        out
    }
    fn unknown(&mut self) -> usize {
        self.unknowns += 1;
        self.unknowns - 1
    }
    /// Put this form in the place of the unknown.
    fn replace(&mut self, system: &mut System, unknown: usize, by: &Form) -> Result<bool, Error> {
        for rule in system.take(unknown) {
            self.spend(rule.terms.len() + by.terms.len())?;
            let mut form = rule.form();
            let factor = form.terms.remove(&unknown).ok_or(Error::Limit)?;
            form.add(by, factor)?;
            if !system.add(&form, rule.min, rule.max)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn bounds(&mut self, rules: &[Rule], unknown: usize) -> Result<[Vec<Bound>; 2], Error> {
        let (mut lower, mut upper) = (vec![], vec![]);
        for rule in rules {
            self.spend(rule.terms.len())?;
            let mut rest = rule.form();
            let factor = rest.terms.remove(&unknown).ok_or(Error::Limit)?;
            for (limit, least) in [(rule.min, true), (rule.max, false)] {
                let Some(limit) = limit else { continue };
                // factor * unknown is at least, or at most, the limit without the rest.
                let sign = factor.signum();
                let mut form = Form {
                    constant: times(limit, sign)?,
                    ..Form::default()
                };
                form.add(&rest, -sign)?;
                let bounds = if least == (sign > 0) {
                    &mut lower
                } else {
                    &mut upper
                };
                bounds.push((factor.abs(), form))
            }
        }
        Ok([lower, upper])
    }
    fn pairs(&mut self, lower: &[Bound], upper: &[Bound]) -> Result<Vec<Pair>, Error> {
        let mut pairs = vec![];
        for (b, low) in lower {
            for (a, high) in upper {
                self.spend(low.terms.len() + high.terms.len())?;
                // The bounds meet at the least common multiple of their factors.
                let both = common(*a, *b);
                let (up, down) = (b / both, a / both);
                let mut form = Form::default();
                form.add(high, up)?;
                form.add(low, -down)?;
                let factor = form.terms.values().fold(0, |a, &b| common(a, b));
                // The product of a - 1 and b - 1, divided by the common factor.
                let whole = plus(times(down, *b)?, 1 - up - down)?;
                // Without terms the constant alone says it.
                let fit = |n: i128| -> Result<i128, Error> {
                    if factor == 0 {
                        return Ok(if form.constant >= n { 0 } else { 1 });
                    }
                    let least = above(plus(n, -form.constant)?, factor);
                    plus(times(least, factor)?, form.constant)
                };
                let (real, whole) = (fit(0)?, fit(whole)?);
                if factor == 0 {
                    form.constant = 0
                }
                pairs.push(Pair { form, real, whole })
            }
        }
        Ok(pairs)
    }
    /// Numbers that meet all rules, or none if there are none.
    fn find(&mut self, mut system: System, depth: usize) -> Result<Option<Values>, Error> {
        if depth > DEPTH {
            return Err(Error::Limit);
        }
        let mut steps = vec![];
        let rest = loop {
            if let Some(&at) = system.equal.first() {
                if !self.equation(&mut system, at, &mut steps)? {
                    return Ok(None);
                }
                continue;
            }
            // The unknown with the fewest rules whose bounds leave no gap.
            let mut found = None;
            let mut hard: Option<(usize, _)> = None;
            for &(_, unknown) in &system.order {
                let rules: Vec<_> = system.uses[&unknown]
                    .iter()
                    .map(|at| system.rules[at].clone())
                    .collect();
                let [lower, upper] = self.bounds(&rules, unknown)?;
                let pairs = self.pairs(&lower, &upper)?;
                let gaps = pairs.iter().filter(|pair| pair.real != pair.whole).count();
                let part = (unknown, lower, upper, pairs);
                if gaps == 0 {
                    found = Some(part);
                    break;
                }
                if hard.as_ref().is_none_or(|(n, _)| gaps < *n) {
                    hard = Some((gaps, part))
                }
            }
            if let Some((unknown, lower, upper, pairs)) = found {
                system.take(unknown);
                for pair in pairs {
                    if !system.add(&pair.form, Some(pair.real), None)? {
                        return Ok(None);
                    }
                }
                steps.push(Step::Between(unknown, lower, upper));
                continue;
            }
            let Some((_, part)) = hard else {
                break Values::new();
            };
            match self.gap(system, part, depth, &mut steps)? {
                Some(values) => break values,
                None => return Ok(None),
            }
        };
        self.settle(steps, rest).map(Some)
    }
    /// Take out one unknown by an equation. If no factor in it is one, another
    /// unknown makes the factors smaller, as for a greatest common divisor.
    fn equation(
        &mut self,
        system: &mut System,
        at: usize,
        steps: &mut Vec<Step>,
    ) -> Result<bool, Error> {
        let rule = system.remove(at).ok_or(Error::Limit)?;
        let value = rule.min.ok_or(Error::Limit)?;
        self.spend(rule.terms.len())?;
        let size = |&&(unknown, n): &&(usize, i128)| {
            (n.abs(), system.uses.get(&unknown).map_or(0, BTreeSet::len))
        };
        let &(unknown, n) = rule.terms.iter().min_by_key(size).ok_or(Error::Limit)?;
        let mut by = Form::default();
        let others = rule.terms.iter().filter(|(other, _)| *other != unknown);
        if n.abs() == 1 {
            by.constant = times(value, n)?;
            for &(other, m) in others {
                by.term(other, times(m, -n)?)?
            }
        } else {
            let new = self.unknown();
            let mut smaller = Form::default();
            by.term(new, 1)?;
            smaller.term(new, n)?;
            for &(other, m) in others {
                by.term(other, -m.div_euclid(n))?;
                smaller.term(other, m.rem_euclid(n))?
            }
            if !system.add(&smaller, Some(value), Some(value))? {
                return Ok(false);
            }
        }
        let good = self.replace(system, unknown, &by)?;
        steps.push(Step::Equal(unknown, by));
        Ok(good)
    }
    /// No unknown can be taken out without a gap. Look where every number has a
    /// whole one in its place, then whether there are any numbers at all, and then
    /// at the few places close to a lower bound that are left.
    fn gap(
        &mut self,
        mut system: System,
        (unknown, lower, upper, pairs): (usize, Vec<Bound>, Vec<Bound>, Vec<Pair>),
        depth: usize,
        steps: &mut Vec<Step>,
    ) -> Result<Option<Values>, Error> {
        let full = system.clone();
        system.take(unknown);
        for whole in [true, false] {
            let mut next = system.clone();
            self.spend(next.rules.len())?;
            let mut good = true;
            for pair in &pairs {
                let least = if whole { pair.whole } else { pair.real };
                good &= next.add(&pair.form, Some(least), None)?
            }
            let found = if good {
                self.find(next, depth + 1)?
            } else {
                None
            };
            if whole && let Some(values) = found {
                steps.push(Step::Between(unknown, lower, upper));
                return Ok(Some(values));
            }
            if !whole && found.is_none() {
                return Ok(None);
            }
        }
        let most = upper.iter().map(|(a, _)| *a).max().ok_or(Error::Limit)?;
        for (b, low) in lower {
            let last = below(plus(times(most, b)?, -plus(most, b)?)?, most);
            for i in 0..=last {
                self.spend(full.rules.len())?;
                let mut next = full.clone();
                let mut form = Form::default();
                form.term(unknown, b)?;
                form.add(&low, -1)?;
                if next.add(&form, Some(i), Some(i))?
                    && let Some(values) = self.find(next, depth + 1)?
                {
                    return Ok(Some(values));
                }
            }
        }
        Ok(None)
    }
    /// Give each unknown its value, the last one first.
    fn settle(&mut self, steps: Vec<Step>, mut values: Values) -> Result<Values, Error> {
        for step in steps.into_iter().rev() {
            let (unknown, n) = match step {
                Step::Equal(unknown, form) => (unknown, value(&form, &mut values)?),
                Step::Between(unknown, lower, upper) => {
                    let mut ends = [None, None];
                    for (b, form) in &lower {
                        ends[0] = ends[0].max(Some(above(value(form, &mut values)?, *b)))
                    }
                    for (a, form) in &upper {
                        let n = below(value(form, &mut values)?, *a);
                        ends[1] = Some(ends[1].map_or(n, |m: i128| m.min(n)))
                    }
                    (unknown, ends[0].or(ends[1]).unwrap_or(0))
                }
            };
            values.insert(unknown, n);
        }
        Ok(values)
    }
}

/// Choice. So much of the fuel is for one part of the ranges.
const PART: usize = 1 << 16;

struct Builder<'a> {
    search: &'a mut Search,
    system: System,
    /// Each length is an unknown, or a number if its range has only one.
    symbols: BTreeMap<&'a str, Form>,
    limits: BTreeMap<usize, (i128, i128)>,
    /// The product of these unknowns, in order, is one more unknown.
    products: BTreeMap<Vec<usize>, usize>,
    factors: BTreeMap<usize, Vec<usize>>,
    quotients: BTreeMap<(Form, i128), usize>,
    /// What is left of a factor after a division by this number, if the products in a
    /// rest are made of these.
    rests: Option<BTreeMap<(usize, i128), usize>>,
    ranges: &'a Ranges,
    good: bool,
}
impl<'a> Builder<'a> {
    fn rule(&mut self, form: &Form, min: Option<i128>, max: Option<i128>) -> Result<(), Error> {
        self.search.spend(form.terms.len())?;
        self.good &= self.system.add(form, min, max)?;
        Ok(())
    }
    fn symbol(&mut self, name: &'a str) -> Result<Form, Error> {
        if let Some(form) = self.symbols.get(name) {
            return Ok(form.clone());
        }
        let (min, max) = self.ranges.get(name).copied().unwrap_or((0, u32::MAX));
        let (min, max) = (min.into(), max.into());
        let mut form = Form::default();
        if min == max {
            form.constant = min
        } else {
            let at = self.search.unknown();
            self.limits.insert(at, (min, max));
            form.term(at, 1)?;
            self.rule(&form, Some(min), Some(max))?
        }
        self.symbols.insert(name, form.clone());
        Ok(form)
    }
    /// The product of these unknowns. The one without the last of them comes first.
    fn unknown(&mut self, factors: Vec<usize>) -> usize {
        if let [one] = factors[..] {
            return one;
        }
        if let Some(&at) = self.products.get(&factors) {
            return at;
        }
        self.unknown(factors[..factors.len() - 1].to_vec());
        let at = self.search.unknown();
        self.factors.insert(at, factors.clone());
        self.products.insert(factors, at);
        at
    }
    /// Multiplied out, so equal products have equal forms.
    fn product(&mut self, a: &Form, b: &Form) -> Result<Form, Error> {
        let mut out = Form::default();
        out.add(a, b.constant)?;
        out.constant = 0;
        out.add(b, a.constant)?;
        for (x, n) in &a.terms {
            for (y, m) in &b.terms {
                let parts = [x, y].map(|at| self.factors.get(at).cloned().unwrap_or(vec![*at]));
                let mut factors = parts.concat();
                factors.sort_unstable();
                self.search.spend(factors.len())?;
                let at = self.unknown(factors);
                out.term(at, times(*n, *m)?)?
            }
        }
        Ok(out)
    }
    fn number(&mut self, number: &'a Number<'a>) -> Result<Form, Error> {
        let mut out = Form::default();
        for (n, sizes) in &number.0 {
            let mut all = Form {
                constant: *n,
                ..Form::default()
            };
            for d in sizes {
                let mut form = Form::default();
                self.size(d, 1, None, &mut form)?;
                all = self.product(&all, &form)?
            }
            out.add(&all, 1)?
        }
        Ok(out)
    }
    /// The rest of this length after a division, instead of the length.
    fn rest(&mut self, length: Form, k: i128) -> Result<Form, Error> {
        let Some(rests) = &mut self.rests else {
            return Ok(length);
        };
        let mut out = Form::default();
        let Some((&at, _)) = length.terms.first_key_value() else {
            out.constant = length.constant.rem_euclid(k);
            return Ok(out);
        };
        let (min, max) = self.limits.get(&at).copied().ok_or(Error::Limit)?;
        if min >= 0 && max < k {
            return Ok(length);
        }
        let rest = match rests.get(&(at, k)) {
            Some(&rest) => rest,
            None => {
                let [rest, quotient] = [self.search.unknown(), self.search.unknown()];
                self.limits.insert(rest, (0, k - 1));
                rests.insert((at, k), rest);
                let mut form = length;
                form.term(rest, -1)?;
                form.term(quotient, -k)?;
                self.rule(&form, Some(0), Some(0))?;
                form = Form::default();
                form.term(rest, 1)?;
                self.rule(&form, Some(0), Some(k - 1))?;
                rest
            }
        };
        out.term(rest, 1)?;
        Ok(out)
    }
    /// The least and the greatest value, if each unknown had its own one.
    fn reach(&self, form: &Form) -> Option<(i128, i128)> {
        let mut all = (form.constant, form.constant);
        for (at, &n) in &form.terms {
            let one = std::slice::from_ref(at);
            let factors = self.factors.get(at).map_or(one, |factors| &factors[..]);
            let mut ends = (n, n);
            for at in factors {
                let (min, max) = self.limits.get(at)?;
                let products = [ends.0, ends.1].map(|x| [min, max].map(|y| x.checked_mul(*y)));
                let mut corners = vec![];
                for product in products.concat() {
                    corners.push(product?)
                }
                ends = (*corners.iter().min()?, *corners.iter().max()?)
            }
            all = (all.0.checked_add(ends.0)?, all.1.checked_add(ends.1)?)
        }
        Some(all)
    }
    /// Add this size so many times. If only its rest after a division counts, a product
    /// has the same one as the product of the rests, and these have few values.
    fn size(
        &mut self,
        d: &'a Dim,
        factor: i128,
        modulo: Option<i128>,
        out: &mut Form,
    ) -> Result<(), Error> {
        self.search.spend(0)?;
        match d {
            Dim::Lit(n) => out.constant = plus(out.constant, times((*n).into(), factor)?)?,
            Dim::Var(name) => out.add(&self.symbol(name)?, factor)?,
            Dim::Add(a, b) => {
                self.size(a, factor, modulo, out)?;
                self.size(b, factor, modulo, out)?
            }
            Dim::Scale(n, a) => self.size(a, times(factor, (*n).into())?, modulo, out)?,
            Dim::Product(a, b) => {
                let [mut a, mut b] = [self.symbol(&a.name)?, self.symbol(&b.name)?];
                if let Some(k) = modulo {
                    (a, b) = (self.rest(a, k)?, self.rest(b, k)?)
                }
                out.add(&self.product(&a, &b)?, factor)?
            }
            Dim::FloorDiv(a, k) | Dim::Mod(a, k) => {
                let k = i128::from(k.get());
                let rest = matches!(d, Dim::Mod(..));
                // The range may leave one quotient only.
                if let Ok((min, max)) = span(a, self.ranges)
                    && below(min, k) == below(max, k)
                {
                    let quotient = below(min, k);
                    // The answer names every length, also one that changes nothing.
                    let mut names = vec![];
                    symbols(a, &mut names);
                    for name in names {
                        self.symbol(name)?;
                    }
                    if rest {
                        self.size(a, factor, modulo, out)?;
                        out.constant = plus(out.constant, times(times(quotient, -k)?, factor)?)?
                    } else {
                        out.constant = plus(out.constant, times(quotient, factor)?)?
                    }
                    return Ok(());
                }
                let mut inner = Form::default();
                self.size(a, 1, rest.then_some(k), &mut inner)?;
                if inner.terms.is_empty() {
                    let n = if rest {
                        inner.constant.rem_euclid(k)
                    } else {
                        below(inner.constant, k)
                    };
                    out.constant = plus(out.constant, times(n, factor)?)?;
                    return Ok(());
                }
                let key = (inner, k);
                let quotient = match self.quotients.get(&key) {
                    Some(&at) => at,
                    None => {
                        let at = self.search.unknown();
                        let mut rest = key.0.clone();
                        rest.term(at, -k)?;
                        self.rule(&rest, Some(0), Some(k - 1))?;
                        if let Some((min, max)) = self.reach(&key.0) {
                            self.limits.insert(at, (below(min, k), below(max, k)));
                        }
                        self.quotients.insert(key.clone(), at);
                        at
                    }
                };
                if rest {
                    out.add(&key.0, factor)?;
                    out.term(quotient, times(-k, factor)?)?
                } else {
                    out.term(quotient, factor)?
                }
            }
        }
        Ok(())
    }
    /// Split the ranges of the factors until a product is exact.
    fn solve(self) -> Result<Option<Values>, Error> {
        if !self.good {
            return Ok(None);
        }
        let mut products: Vec<_> = self.products.iter().collect();
        products.sort_by_key(|(factors, _)| factors.len());
        let used: BTreeSet<_> = products.iter().flat_map(|p| p.0).collect();
        let limits = used.into_iter().map(|at| {
            let limits = self.limits.get(at).copied();
            limits.map(|limits| (*at, limits)).ok_or(Error::Limit)
        });
        let mut boxes = vec![limits.collect::<Result<BTreeMap<_, _>, _>>()?];
        while let Some(limits) = boxes.pop() {
            self.search
                .spend(self.system.rules.len() + products.len())?;
            let mut system = self.system.clone();
            let mut good = true;
            for (&at, &(min, max)) in &limits {
                let mut form = Form::default();
                form.term(at, 1)?;
                good &= system.add(&form, Some(min), Some(max))?
            }
            // A product is the last factor and the product of the ones before it.
            let mut all = limits.clone();
            for &(factors, &at) in &products {
                let (last, before) = factors.split_last().ok_or(Error::Limit)?;
                let before = match before {
                    [one] => one,
                    more => &self.products[more],
                };
                let [a, b] = [before, last].map(|at| (*at, all[at]));
                // Both factors keep a distance of at least zero from their ends.
                let mut ends = vec![];
                for (x, y, sign) in [
                    (a.1.0, b.1.0, 1),
                    (a.1.1, b.1.1, 1),
                    (a.1.0, b.1.1, -1),
                    (a.1.1, b.1.0, -1),
                ] {
                    let corner = times(x, y)?;
                    ends.push(corner);
                    let mut form = Form {
                        constant: times(corner, sign)?,
                        ..Form::default()
                    };
                    form.term(at, sign)?;
                    form.term(a.0, times(y, -sign)?)?;
                    form.term(b.0, times(x, -sign)?)?;
                    good &= system.add(&form, Some(0), None)?
                }
                ends.sort_unstable();
                all.insert(at, (ends[0], ends[3]));
            }
            if !good {
                continue;
            }
            let width = |at: &usize| limits[at].1 - limits[at].0;
            let widest = limits.keys().copied().max_by_key(width);
            let widest = widest.filter(|at| width(at) > 0);
            // A range that takes too much work is split like one that is not exact.
            let part = match widest {
                Some(_) => PART.min(self.search.fuel),
                None => self.search.fuel,
            };
            let rest = std::mem::replace(&mut self.search.fuel, part) - part;
            let found = self.search.find(system, 0);
            self.search.fuel += rest;
            let (at, middle) = match (found, widest) {
                (Ok(None), _) => continue,
                (Ok(Some(values)), _) => {
                    let value = |at: usize| values.get(&at).copied().unwrap_or(0);
                    let wrong = |p: &&(&Vec<usize>, &usize)| {
                        let mut factors = p.0.iter().map(|&at| value(at));
                        factors.try_fold(1i128, |a, b| a.checked_mul(b)) != Some(value(*p.1))
                    };
                    let Some(p) = products.iter().find(wrong) else {
                        return Ok(Some(values));
                    };
                    let factors = p.0.iter().copied();
                    let at = factors.max_by_key(width).ok_or(Error::Limit)?;
                    (at, value(at))
                }
                (Err(Error::Limit), Some(at)) => (at, below(limits[&at].0 + limits[&at].1, 2)),
                (Err(e), _) => return Err(e),
            };
            let (min, max) = limits[&at];
            // At an end of a range the product is exact, so the value is inside.
            let middle = middle.clamp(min, max - 1);
            for range in [(plus(middle, 1)?, max), (min, middle)] {
                let mut next = limits.clone();
                next.insert(at, range);
                boxes.push(next)
            }
        }
        Ok(None)
    }
}

pub(crate) fn symbols<'a>(d: &'a Dim, out: &mut Vec<&'a str>) {
    match d {
        Dim::Lit(_) => (),
        Dim::Var(name) => out.push(name),
        Dim::Add(a, b) => {
            symbols(a, out);
            symbols(b, out)
        }
        Dim::Scale(_, a) | Dim::FloorDiv(a, _) | Dim::Mod(a, _) => symbols(a, out),
        Dim::Product(a, b) => out.extend([a.name.as_str(), &b.name]),
    }
}
/// Sizes that have one value, and the least and the greatest one it may have. None is
/// above the greatest `u64` (4345).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Sizes<'a> {
    pub least: u64,
    pub most: u64,
    pub dims: BTreeSet<&'a Dim>,
}
impl<'a> Sizes<'a> {
    pub fn from(least: u64, dims: BTreeSet<&'a Dim>) -> Self {
        let most = u64::MAX;
        Self { least, most, dims }
    }
}
/// A sum of products of sizes, each with its factor.
pub(crate) struct Number<'a>(pub Vec<(i128, Vec<&'a Dim>)>);
impl<'a> Number<'a> {
    pub fn symbols(&self) -> Vec<&'a str> {
        let mut out = vec![];
        let sizes = self.0.iter().flat_map(|(_, sizes)| sizes);
        sizes.for_each(|d| symbols(d, &mut out));
        out
    }
    /// Whether it is positive, if all of these sizes have a possible value. Exact for
    /// every product, also for one above 128 bits.
    pub fn positive(&self, lengths: &Lengths) -> Result<Option<bool>, Error> {
        // What is added and what is taken away.
        let mut sums = [Large(vec![]), Large(vec![])];
        for (n, sizes) in &self.0 {
            let factor = n.unsigned_abs();
            let mut product = Large(vec![factor as u64, (factor >> 64) as u64]);
            for d in sizes {
                match d.extent(lengths) {
                    Ok(Some(n)) => product.times(n),
                    Err(Error::Limit) => return Err(Error::Limit),
                    _ => return Ok(None),
                }
            }
            sums[usize::from(*n < 0)].plus(product)
        }
        let [more, less] = sums.map(Large::digits);
        Ok(Some((more.len(), more) > (less.len(), less)))
    }
}
/// A number of any size from zero, in digits of 64 bits, the lowest one first.
struct Large(Vec<u64>);
impl Large {
    fn times(&mut self, n: u64) {
        let mut carry = 0;
        for digit in &mut self.0 {
            let all = u128::from(*digit) * u128::from(n) + carry;
            *digit = all as u64;
            carry = all >> 64
        }
        self.0.push(carry as u64)
    }
    fn plus(&mut self, other: Self) {
        let len = self.0.len().max(other.0.len());
        self.0.resize(len, 0);
        let mut carry = 0;
        let others = other.0.into_iter().chain(std::iter::repeat(0));
        for (digit, n) in self.0.iter_mut().zip(others) {
            let all = u128::from(*digit) + u128::from(n) + carry;
            *digit = all as u64;
            carry = all >> 64
        }
        self.0.push(carry as u64)
    }
    /// The highest one first, without zeros in front.
    fn digits(self) -> Vec<u64> {
        self.0.into_iter().rev().skip_while(|&n| n == 0).collect()
    }
}
pub(crate) type Lengths = BTreeMap<String, u32>;
/// The least and the greatest value of a size, if each part of it had its own
/// lengths. The real ones are not further apart.
pub(crate) fn span(d: &Dim, ranges: &Ranges) -> Result<(i128, i128), Error> {
    let length = |name: &str| {
        let (min, max) = ranges.get(name).copied().unwrap_or((0, u32::MAX));
        (i128::from(min), i128::from(max))
    };
    Ok(match d {
        Dim::Lit(n) => ((*n).into(), (*n).into()),
        Dim::Var(name) => length(name),
        Dim::Add(a, b) => {
            let (a, b) = (span(a, ranges)?, span(b, ranges)?);
            (plus(a.0, b.0)?, plus(a.1, b.1)?)
        }
        Dim::Scale(n, a) => {
            let (min, max) = span(a, ranges)?;
            let (a, b) = (times(min, (*n).into())?, times(max, (*n).into())?);
            (a.min(b), a.max(b))
        }
        Dim::Product(a, b) => {
            let (a, b) = (length(&a.name), length(&b.name));
            (times(a.0, b.0)?, times(a.1, b.1)?)
        }
        Dim::FloorDiv(a, k) => {
            let (min, max) = span(a, ranges)?;
            (below(min, k.get().into()), below(max, k.get().into()))
        }
        Dim::Mod(a, k) => {
            let (min, max) = span(a, ranges)?;
            let k = i128::from(k.get());
            if below(min, k) == below(max, k) {
                (min.rem_euclid(k), max.rem_euclid(k))
            } else {
                (0, k - 1)
            }
        }
    })
}
/// The places of these symbols in groups that have none in common. Each group is a
/// question alone.
fn groups(names: impl Iterator<Item = Vec<impl std::hash::Hash + Eq>>) -> Vec<Vec<usize>> {
    let names: Vec<_> = names.collect();
    let mut joined: Vec<_> = (0..names.len()).collect();
    let mut readers = HashMap::new();
    for (at, names) in names.into_iter().enumerate() {
        for name in names {
            join(&mut joined, *readers.entry(name).or_insert(at), at)
        }
    }
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for at in 0..joined.len() {
        groups.entry(first(&mut joined, at)).or_default().push(at)
    }
    groups.into_values().collect()
}
impl<'a> Sizes<'a> {
    fn symbols(&self) -> Vec<&'a str> {
        let mut names = vec![];
        self.dims.iter().for_each(|d| symbols(d, &mut names));
        names
    }
}

/// Some sets of sizes, and a number that has to be positive.
type Question<'q, 'a> = (&'q [&'q Sizes<'a>], Option<&'q Number<'a>>);
/// Whether these lengths give all sizes of each set one possible value.
fn one_size((sets, number): Question, lengths: &Lengths) -> Result<bool, Error> {
    for set in sets {
        let mut size = None;
        for d in &set.dims {
            let n = match d.extent(lengths) {
                Err(Error::Invalid(_)) => None, // below zero
                n => n?,
            };
            if n.is_none_or(|n| n < set.least || n > set.most) || *size.get_or_insert(n) != n {
                return Ok(false);
            }
        }
    }
    let positive = |n: &Number| Ok(n.positive(lengths)? == Some(true));
    number.map_or(Ok(true), positive)
}
/// Some lengths within their ranges that give all sizes of each set one possible
/// value and make the number positive, or none if there are none.
pub(crate) fn fit(
    sets: &BTreeSet<Sizes>,
    number: Option<&Number>,
    ranges: &Ranges,
    fuel: &mut usize,
) -> Answer<Lengths> {
    let mut search = Search {
        unknowns: 0,
        fuel: std::mem::take(fuel),
    };
    let found = fit_groups(sets, number, ranges, &mut search);
    *fuel = search.fuel;
    Answer::found(found)
}
fn fit_groups(
    sets: &BTreeSet<Sizes>,
    number: Option<&Number>,
    ranges: &Ranges,
    search: &mut Search,
) -> Result<Option<Lengths>, Error> {
    let mut all = Lengths::new();
    let sets: Vec<_> = sets.iter().collect();
    let names = sets.iter().map(|set| set.symbols());
    for group in groups(names.chain(number.map(Number::symbols))) {
        let number = number.filter(|_| group.contains(&sets.len()));
        let group: Vec<_> = group
            .iter()
            .filter_map(|&at| sets.get(at).copied())
            .collect();
        let narrow;
        let ranges = match number {
            Some(n) if n.0.iter().any(|(_, sizes)| sizes.len() > 1) => {
                let Some(found) = narrower(&group, n, ranges, search)? else {
                    return Ok(None);
                };
                narrow = found;
                &narrow
            }
            _ => ranges,
        };
        // Each way first gets a part of the fuel, and then all that is left. So a
        // question with only a few lengths does not take the fuel of the others.
        let plain = |q, r: &_, s: &mut _| fit_group(q, r, s, false);
        let rests = |q, r: &_, s: &mut _| fit_group(q, r, s, true);
        let every = |q, r: &_, s: &mut _| try_all(q, r, s, u64::MAX);
        let mut found = Err(Error::Limit);
        for (part, share, way) in [
            (PART, 1, &plain as &dyn Fn(_, &_, &mut _) -> _),
            (PART, 1, &try_few),
            (PART, 1, &try_narrow),
            (PART, 1, &rests),
            (PART, 1, &every),
            (usize::MAX, 1, &every),
            (usize::MAX, 2, &rests),
            (usize::MAX, 1, &plain),
        ] {
            if found == Err(Error::Limit) {
                let part = part.min(search.fuel / share);
                found = search.part(part, |search| way((&group, number), ranges, search))
            }
        }
        let Some(lengths) = found? else {
            return Ok(None);
        };
        all.extend(lengths)
    }
    Ok(Some(all))
}
/// The ranges that the sets leave to the lengths in them, or none if there is none.
/// A length has a finite range as well if a slot makes it such a size.
fn narrower(
    sets: &[&Sizes],
    number: &Number,
    ranges: &Ranges,
    search: &mut Search,
) -> Result<Option<Ranges>, Error> {
    let names = sets.iter().flat_map(|set| set.symbols());
    let known = names.chain(number.symbols()).filter_map(|name| {
        let range = ranges.get(name)?;
        Some((name.to_string(), *range))
    });
    let mut out: Ranges = known.collect();
    // One time is enough for each length on the way to another one. A sum could go
    // on for ever.
    for _ in 0..=sets.len() {
        let before = out.clone();
        for set in sets {
            search.spend(set.dims.len())?;
            let mut all = (i128::from(set.least), i128::from(set.most));
            for d in &set.dims {
                let (min, max) = span(d, &out).unwrap_or((i128::MIN, i128::MAX));
                all = (all.0.max(min), all.1.min(max))
            }
            if all.0 > all.1 {
                return Ok(None);
            }
            for d in &set.dims {
                if let Dim::Var(name) = d {
                    let end = |n: i128| u32::try_from(n).map_err(|_| Error::Limit);
                    out.insert(name.clone(), (end(all.0)?, end(all.1)?));
                }
            }
        }
        if out == before {
            break;
        }
    }
    Ok(Some(out))
}
/// Line 3352. A few lengths are a finite question, also with numbers that are too
/// large for the rules. A length that a set makes the same as a size of the ones
/// before it needs no try. Only so many lengths of each range are tried, from both ends.
fn try_all(
    question: Question,
    ranges: &Ranges,
    search: &mut Search,
    most: u64,
) -> Result<Option<Lengths>, Error> {
    let (sets, number) = question;
    let mut names: BTreeSet<_> = sets.iter().flat_map(|set| set.symbols()).collect();
    names.extend(number.into_iter().flat_map(Number::symbols));
    let range = |name: &str| ranges.get(name).copied().unwrap_or((0, u32::MAX));
    // Each size of a set, and the names in it that have no place yet.
    let sizes = sets.iter().enumerate();
    let sizes = sizes.flat_map(|(at, set)| set.dims.iter().map(move |&d| (at, d)));
    let sizes: Vec<_> = sizes.collect();
    let mut open = vec![];
    let mut readers = HashMap::<_, Vec<_>>::new();
    for (place, (_, d)) in sizes.iter().enumerate() {
        let mut names = vec![];
        symbols(d, &mut names);
        let names: BTreeSet<_> = names.into_iter().collect();
        open.push(names.len());
        for name in names {
            readers.entry(name).or_default().push(place)
        }
    }
    // The names in their order, each with the size that gives its length.
    let mut order: Vec<(&str, Option<&Dim>)> = vec![];
    let mut widths: BTreeSet<_> = names
        .iter()
        .map(|&n| (range(n).1 - range(n).0, n))
        .collect();
    let mut count = 1u64;
    let some = |min: u32, max: u32| (u64::from(max - min) + 1).min(most);
    let mut ready: Vec<_> = (0..sizes.len()).filter(|&at| open[at] == 0).collect();
    loop {
        let next: Vec<_> = if let Some(place) = ready.pop() {
            let (at, d) = sizes[place];
            let same = sets[at].dims.iter().filter_map(|other| match other {
                Dim::Var(name) if names.contains(name.as_str()) => Some(name.as_str()),
                _ => None,
            });
            same.map(|name| (name, Some(d))).collect()
        } else if let Some((_, name)) = widths.first().copied() {
            let (min, max) = range(name);
            count = count.saturating_mul(some(min, max));
            vec![(name, None)]
        } else {
            break;
        };
        for (name, size) in next {
            names.remove(name);
            let (min, max) = range(name);
            widths.remove(&(max - min, name));
            order.push((name, size));
            for &place in readers.get(name).into_iter().flatten() {
                open[place] -= 1;
                if open[place] == 0 {
                    ready.push(place)
                }
            }
        }
    }
    let work = (1 + sizes.len() + order.len()) as u64;
    if count.saturating_mul(work) > search.fuel as u64 {
        return Err(Error::Limit);
    }
    // Other lengths may still be an answer if some have none.
    let mut open = false;
    'next: for mut at in 0..count {
        search.spend(sizes.len() + order.len())?;
        let mut lengths = Lengths::new();
        for &(name, size) in &order {
            let (min, max) = range(name);
            let n = if let Some(d) = size {
                let n = match d.extent(&lengths) {
                    Ok(n) => n,
                    Err(Error::Invalid(_)) => None, // below zero
                    Err(_) => {
                        open = true;
                        None
                    }
                };
                match n.and_then(|n| u32::try_from(n).ok()) {
                    Some(n) if (min..=max).contains(&n) => n,
                    _ => continue 'next,
                }
            } else {
                let width = some(min, max);
                let step = (at % width) as u32;
                at /= width;
                if step.is_multiple_of(2) {
                    min + step / 2
                } else {
                    max - step / 2
                }
            };
            lengths.insert(name.to_string(), n);
        }
        match one_size(question, &lengths) {
            Ok(true) => return Ok(Some(lengths)),
            Ok(false) => (),
            Err(_) => open = true,
        }
    }
    if open { Err(Error::Limit) } else { Ok(None) }
}
/// Line 3352. A few lengths with a small range are a finite question each, and what is left
/// is often an easy one: no product has two unknowns then. The narrow ranges come first.
fn try_narrow(
    question: Question,
    ranges: &Ranges,
    search: &mut Search,
) -> Result<Option<Lengths>, Error> {
    /// Choice. So many ways to choose them are few.
    const FEW: u64 = 1 << 8;
    let (sets, number) = question;
    let mut names: BTreeSet<_> = sets.iter().flat_map(|set| set.symbols()).collect();
    names.extend(number.into_iter().flat_map(Number::symbols));
    let widths = names.into_iter().map(|name| {
        let (min, max) = ranges.get(name).copied().unwrap_or((0, u32::MAX));
        (u64::from(max - min) + 1, name, min)
    });
    let mut widths: Vec<_> = widths.collect();
    widths.sort_unstable();
    let (all, mut count) = (widths.len(), 1);
    widths.retain(|(width, ..)| {
        let few = count * width.min(&FEW) < FEW;
        count *= if few { *width } else { 1 };
        few
    });
    // With all of them or with none it is another way.
    if widths.len() == all || count == 1 {
        return Err(Error::Limit);
    }
    let chosen: BTreeSet<_> = widths.iter().map(|&(_, name, _)| name).collect();
    let known = |names: Vec<&str>| names.iter().all(|name| chosen.contains(name));
    let sizes = sets.iter().copied().filter(|set| known(set.symbols()));
    let sizes: Vec<_> = sizes.collect();
    let gap = number.filter(|n| known(n.symbols()));
    // Other lengths may still be an answer if some have none.
    let mut open = false;
    for mut at in 0..count {
        search.spend(all + sets.len())?;
        let (mut lengths, mut narrow) = (Lengths::new(), ranges.clone());
        for &(width, name, min) in &widths {
            let n = min + (at % width) as u32;
            at /= width;
            lengths.insert(name.into(), n);
            narrow.insert(name.into(), (n, n));
        }
        if one_size((&sizes, gap), &lengths) == Ok(false) {
            continue;
        }
        let part = PART / 16;
        match search.part(part, |search| fit_group(question, &narrow, search, false)) {
            Ok(None) => (),
            Err(Error::Limit) => open = true,
            found => return found,
        }
    }
    if open { Err(Error::Limit) } else { Ok(None) }
}
/// Choice. Some lengths at both ends of each range, as many as the fuel is enough for.
/// Many questions have an example there, and the rest of the ranges only makes it harder
/// to find. Without one there is no answer.
fn try_few(
    question: Question,
    ranges: &Ranges,
    search: &mut Search,
) -> Result<Option<Lengths>, Error> {
    let mut found = (2..=16)
        .rev()
        .map(|most| try_all(question, ranges, search, most));
    let found = found.find(|found| found.is_ok()).ok_or(Error::Limit)??;
    found.map(Some).ok_or(Error::Limit)
}
/// With the rests of factors, a small divisor leaves few values also for long ranges. A
/// large one makes the question harder, so there are both ways.
fn fit_group(
    question: Question,
    ranges: &Ranges,
    search: &mut Search,
    rests: bool,
) -> Result<Option<Lengths>, Error> {
    let mut builder = Builder {
        search,
        system: System::default(),
        symbols: BTreeMap::new(),
        limits: BTreeMap::new(),
        products: BTreeMap::new(),
        factors: BTreeMap::new(),
        quotients: BTreeMap::new(),
        rests: rests.then(BTreeMap::new),
        ranges,
        good: true,
    };
    let (sets, number) = question;
    for set in sets {
        let mut first: Option<Form> = None;
        for d in &set.dims {
            let mut form = Form::default();
            builder.size(d, 1, None, &mut form)?;
            if let Some(first) = &first {
                form.add(first, -1)?;
                builder.rule(&form, Some(0), Some(0))?
            } else {
                // Only what the ranges do not say already.
                let (min, max) = span(d, ranges).unwrap_or((i128::MIN, i128::MAX));
                let least = Some(set.least.into()).filter(|&n| min < n);
                let most = Some(set.most.into()).filter(|&n| max > n);
                if least.or(most).is_some() {
                    builder.rule(&form, least, most)?
                }
                first = Some(form)
            }
        }
    }
    if let Some(number) = number {
        let form = builder.number(number)?;
        builder.rule(&form, Some(1), None)?
    }
    // Without any rests it is the other way once more.
    if builder.rests.as_ref().is_some_and(BTreeMap::is_empty) {
        return Err(Error::Limit);
    }
    let symbols = std::mem::take(&mut builder.symbols);
    let Some(mut values) = builder.solve()? else {
        return Ok(None);
    };
    let mut lengths = Lengths::new();
    for (name, form) in symbols {
        let n = value(&form, &mut values)?;
        lengths.insert(name.to_string(), n.try_into().map_err(|_| Error::Limit)?);
    }
    // The answer does not rest on the search.
    if !one_size(question, &lengths)? {
        return Err(Error::Limit);
    }
    Ok(Some(lengths))
}

/// What an operation or an array needs besides sizes from zero to the greatest `u64`.
/// Some lengths may break it, and then the design is refused when it runs.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Need<'a> {
    /// The axis is not empty.
    Some(&'a Dim),
    /// The size is not this number.
    Not(&'a Dim, u64),
    /// The product is at most this number, also if a size is zero (4344).
    Most(u64, Vec<&'a Dim>),
}
impl<'a> Need<'a> {
    /// The last kind.
    pub const ALL: usize = 3;
    fn symbols(&self) -> Vec<&'a str> {
        let mut names = vec![];
        match self {
            Self::Some(d) | Self::Not(d, _) => symbols(d, &mut names),
            Self::Most(_, dims) => dims.iter().for_each(|d| symbols(d, &mut names)),
        }
        names
    }
    fn work(&self) -> usize {
        match self {
            Self::Most(_, dims) => dims.len(),
            _ => 1,
        }
    }
    pub fn kind(&self) -> usize {
        match self {
            Self::Some(_) => 1,
            Self::Not(..) => 2,
            Self::Most(..) => 3,
        }
    }
    /// Whether all lengths within the ranges meet it.
    pub fn always(&self, ranges: &Ranges) -> bool {
        let span = |d: &Dim| span(d, ranges).ok();
        match self {
            Self::Some(d) => span(d).is_some_and(|(min, _)| min > 0),
            Self::Not(d, n) => {
                let n = i128::from(*n);
                span(d).is_some_and(|(min, max)| min > n || max < n)
            }
            Self::Most(most, dims) => {
                let mut ends = dims.iter().map(|d| span(d).map(|(_, max)| max.max(0)));
                let product = ends.try_fold(1i128, |a, b| a.checked_mul(b?));
                product.is_some_and(|n| n <= (*most).into())
            }
        }
    }
    /// If these lengths break it, the ways to meet it. Each has some more limits and
    /// needs, none allows the same lengths, and together they allow all others.
    fn ways(&self, lengths: &Lengths) -> Result<Option<Vec<Way<'a>>>, Error> {
        let size = |d: &Dim| d.extent(lengths)?.ok_or(Error::Limit);
        let between = |least, most, d: &'a Dim| Sizes {
            least,
            most,
            dims: [d].into(),
        };
        Ok(match self {
            Self::Some(d) if size(d)? == 0 => Some(vec![(vec![between(1, u64::MAX, d)], vec![])]),
            &Self::Not(d, n) if size(d)? == n => {
                let low = n.checked_sub(1).map(|most| between(0, most, d));
                let high = n.checked_add(1).map(|least| between(least, u64::MAX, d));
                Some(
                    [low, high]
                        .into_iter()
                        .flatten()
                        .map(|s| (vec![s], vec![]))
                        .collect(),
                )
            }
            Self::Most(most, dims) => {
                let sizes = dims
                    .iter()
                    .map(|d| size(d))
                    .collect::<Result<Vec<_>, _>>()?;
                let product = |sizes: &[u64]| sizes.iter().try_fold(1u64, |a, &b| a.checked_mul(b));
                if sizes.contains(&0) || product(&sizes).is_some_and(|n| n <= *most) {
                    return Ok(None);
                }
                let (&d, rest) = dims.split_last().ok_or(Error::Limit)?;
                if rest.is_empty() {
                    return Ok(Some(vec![(vec![between(0, *most, d)], vec![])]));
                }
                // Either the last size is below a number in the middle, or the product
                // of the others has to be so much smaller. Both exclude these lengths.
                let size = sizes[rest.len()];
                let least = product(&sizes[..rest.len()]).map_or(1, |n| most / n + 1);
                let middle = (u128::from(least) * u128::from(size)).isqrt();
                let middle = u64::try_from(middle).map_err(|_| Error::Limit)?;
                let others = Self::Most(most / middle, rest.to_vec());
                Some(vec![
                    (vec![between(0, middle - 1, d)], vec![]),
                    (vec![between(middle, u64::MAX, d)], vec![others]),
                ])
            }
            _ => None,
        })
    }
}
type Way<'a> = (Vec<Sizes<'a>>, Vec<Need<'a>>);
/// Line 3471. Whether some lengths within their ranges give all sizes of each set one
/// possible value and meet all needs together.
pub(crate) fn meet(
    sets: &BTreeSet<Sizes>,
    needs: &BTreeSet<Need>,
    ranges: &Ranges,
    fuel: &mut usize,
) -> Answer {
    let sets: Vec<_> = sets.iter().collect();
    let needs: Vec<_> = needs.iter().collect();
    let names = sets.iter().map(|set| set.symbols());
    let groups = groups(names.chain(needs.iter().map(|need| need.symbols())));
    Answer::all(groups.into_iter().map(|group| {
        let (a, b): (Vec<_>, Vec<_>) = group.into_iter().partition(|&at| at < sets.len());
        let limits = a.into_iter().map(|at| sets[at].clone()).collect();
        let needs = b.into_iter().map(|at| needs[at - sets.len()].clone());
        meet_group((limits, needs.collect()), ranges, fuel)
    }))
}
fn meet_group(all: (BTreeSet<Sizes>, Vec<Need>), ranges: &Ranges, fuel: &mut usize) -> Answer {
    let mut ways = vec![all];
    // Another way may still give lengths if one has no answer.
    let mut none = Answer::No;
    while let Some((limits, needs)) = ways.pop() {
        let work = limits.len() + needs.iter().map(Need::work).sum::<usize>();
        let Some(rest) = fuel.checked_sub(work) else {
            return Answer::Unknown;
        };
        *fuel = rest;
        let mut lengths = match fit(&limits, None, ranges, fuel) {
            Answer::Yes(lengths) => lengths,
            Answer::No => continue,
            Answer::Unknown => {
                none = Answer::Unknown;
                continue;
            }
        };
        // No limit has to do with the other lengths. A small one is enough.
        for name in needs.iter().flat_map(Need::symbols) {
            let (min, max) = ranges.get(name).copied().unwrap_or((0, u32::MAX));
            lengths.entry(name.into()).or_insert(min.max(1).min(max));
        }
        // The needs that come later are the narrower ones.
        let mut broken = needs.iter().rev().map(|need| need.ways(&lengths));
        let more = match broken.find_map(Result::transpose) {
            None => return Answer::Yes(()),
            Some(Ok(more)) => more,
            Some(Err(_)) => {
                none = Answer::Unknown;
                continue;
            }
        };
        for (sizes, others) in more.into_iter().rev() {
            let mut limits = limits.clone();
            limits.extend(sizes);
            let mut needs = needs.clone();
            needs.extend(others);
            ways.push((limits, needs))
        }
    }
    none
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BoundedDim;

    /// Line 3352. Two lengths have a small range and one has none, so the question is not a
    /// finite one, and it has products of unknowns. For each choice of the two it is easy.
    #[test]
    fn a_few_narrow_lengths_decide_a_question() {
        let add = |a: Dim, b: Dim| Dim::Add(Box::new(a), Box::new(b));
        let length = |part: u32, name: &str| Dim::Var(format!("{name}{part}"));
        let product = |part: u32, a: &str, b: &str| {
            let factor = |name: &str| BoundedDim {
                name: format!("{name}{part}"),
                min: 0,
                max: u32::MAX,
            };
            Dim::Product(factor(a), factor(b))
        };
        let half = |d: Dim| d.floor_div(2).unwrap();
        let written = |part| half(add(length(part, "T"), length(part, "U")));
        let spelled = |part| half(add(length(part, "U"), product(part, "T", "one")));
        // The first length and 2 is a third of the product, so it is 2 to 4.
        let sets = [
            [
                add(length(0, "T"), Dim::Lit(2)),
                product(0, "T", "V").floor_div(3).unwrap(),
            ],
            [written(0), written(1)],
            [spelled(0), written(1)],
            [spelled(0), spelled(1)],
            [product(0, "T", "V"), product(1, "T", "V")],
        ];
        let sets = sets.iter().map(|set| Sizes::from(0, set.iter().collect()));
        let sets: BTreeSet<_> = sets.collect();
        let ranges: Ranges = [0, 1]
            .into_iter()
            .flat_map(|part| {
                let ranges = [("T", (2, 5)), ("V", (2, 7)), ("one", (1, 1))];
                ranges.map(|(name, range)| (format!("{name}{part}"), range))
            })
            .collect();
        let area = product(0, "T", "V");
        for (more_than, some) in [(14, true), (19, true), (20, false)] {
            let less = Dim::Lit(more_than);
            let number = Number(vec![(1, vec![&area]), (-1, vec![&less])]);
            let found = fit(&sets, Some(&number), &ranges, &mut (1 << 18));
            match found {
                Answer::Yes(lengths) => assert!(some, "{more_than} {lengths:?}"),
                Answer::No => assert!(!some, "{more_than}"),
                Answer::Unknown => panic!("{more_than}"),
            }
        }
    }
}
