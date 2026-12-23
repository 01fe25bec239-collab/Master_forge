//! Whether some lengths fit. Sizes are sums, multiples, quotients and remainders by
//! a positive number, and products of two lengths with a finite range. Without
//! products this is a system of linear rules over whole numbers (3351). It is
//! decided by taking out one unknown after the other. A product is enclosed by
//! linear rules, and its ranges are split until it is exact (3352). If that does
//! not end and only a few lengths are possible, they are tried one by one.
//!
//! The answer yes comes with lengths, and these are put into the sizes again. No
//! answer within the limit of work is `Error::Limit`.
use crate::graph::{first, join};
use crate::slots::{Sum, common, plus, times};
use crate::validate::Ranges;
use crate::{Dim, Error};
use std::collections::{BTreeMap, BTreeSet, HashMap};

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

/// The product of two unknowns is a third one.
#[derive(Clone, Copy)]
struct Product {
    value: usize,
    factors: [usize; 2],
}
struct Builder<'a> {
    search: &'a mut Search,
    system: System,
    /// Each length is an unknown, or a number if its range has only one.
    symbols: BTreeMap<&'a str, Form>,
    limits: BTreeMap<usize, (i128, i128)>,
    products: BTreeMap<[usize; 2], Product>,
    quotients: BTreeMap<(Form, i128), usize>,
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
    fn size(&mut self, d: &'a Dim, factor: i128, out: &mut Form) -> Result<(), Error> {
        self.search.spend(0)?;
        match d {
            Dim::Lit(n) => out.constant = plus(out.constant, times((*n).into(), factor)?)?,
            Dim::Var(name) => out.add(&self.symbol(name)?, factor)?,
            Dim::Add(a, b) => {
                self.size(a, factor, out)?;
                self.size(b, factor, out)?
            }
            Dim::Scale(n, a) => self.size(a, times(factor, (*n).into())?, out)?,
            Dim::Product(a, b) => {
                let [a, b] = [self.symbol(&a.name)?, self.symbol(&b.name)?];
                let unknown = |form: &Form| form.terms.keys().next().copied();
                let (Some(x), Some(y)) = (unknown(&a), unknown(&b)) else {
                    let (n, form) = if a.terms.is_empty() {
                        (a.constant, b)
                    } else {
                        (b.constant, a)
                    };
                    return out.add(&form, times(n, factor)?);
                };
                let factors = [x.min(y), x.max(y)];
                let value = match self.products.get(&factors) {
                    Some(product) => product.value,
                    None => {
                        let value = self.search.unknown();
                        self.products.insert(factors, Product { value, factors });
                        value
                    }
                };
                out.term(value, factor)?
            }
            Dim::FloorDiv(a, k) | Dim::Mod(a, k) => {
                let k = i128::from(k.get());
                let mut inner = Form::default();
                self.size(a, 1, &mut inner)?;
                if inner.terms.is_empty() {
                    let n = match d {
                        Dim::Mod(..) => inner.constant.rem_euclid(k),
                        _ => below(inner.constant, k),
                    };
                    out.constant = plus(out.constant, times(n, factor)?)?;
                    return Ok(());
                }
                // The range may leave one quotient only.
                if let Ok((min, max)) = span(a, self.ranges)
                    && below(min, k) == below(max, k)
                {
                    let quotient = below(min, k);
                    if matches!(d, Dim::Mod(..)) {
                        inner.constant = plus(inner.constant, times(quotient, -k)?)?;
                        return out.add(&inner, factor);
                    }
                    out.constant = plus(out.constant, times(quotient, factor)?)?;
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
                        self.quotients.insert(key.clone(), at);
                        at
                    }
                };
                if matches!(d, Dim::Mod(..)) {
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
        let products: Vec<_> = self.products.into_values().collect();
        let mut boxes = vec![self.limits];
        while let Some(limits) = boxes.pop() {
            self.search.spend(self.system.rules.len())?;
            let mut system = self.system.clone();
            let mut good = true;
            for (&at, &(min, max)) in limits.iter().filter(|_| !products.is_empty()) {
                let mut form = Form::default();
                form.term(at, 1)?;
                good &= system.add(&form, Some(min), Some(max))?
            }
            for p in &products {
                let [a, b] = p.factors.map(|at| (at, limits[&at]));
                // Both factors keep a distance of at least zero from their ends.
                for (x, y, sign) in [
                    (a.1.0, b.1.0, 1),
                    (a.1.1, b.1.1, 1),
                    (a.1.0, b.1.1, -1),
                    (a.1.1, b.1.0, -1),
                ] {
                    let mut form = Form {
                        constant: times(times(x, y)?, sign)?,
                        ..Form::default()
                    };
                    form.term(p.value, sign)?;
                    form.term(a.0, times(y, -sign)?)?;
                    form.term(b.0, times(x, -sign)?)?;
                    good &= system.add(&form, Some(0), None)?
                }
            }
            if !good {
                continue;
            }
            let width = |at: &usize| limits[at].1 - limits[at].0;
            let factors = products.iter().flat_map(|p| p.factors);
            let widest = factors.max_by_key(width).filter(|at| width(at) > 0);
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
                    let wrong = |p: &&Product| {
                        let [a, b] = p.factors.map(value);
                        a.checked_mul(b) != Some(value(p.value))
                    };
                    let Some(p) = products.iter().find(wrong) else {
                        return Ok(Some(values));
                    };
                    let factors = p.factors.into_iter();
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
/// Sizes that have one value, and the least one it may have. The greatest one is
/// the greatest `u64` (4345).
pub(crate) type Sizes<'a> = (u64, BTreeSet<&'a Dim>);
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
/// The sets in groups that have no symbol in common. Each is a question alone.
fn groups<'a>(sets: &'a BTreeSet<Sizes<'a>>) -> Vec<Vec<&'a Sizes<'a>>> {
    let mut joined: Vec<_> = (0..sets.len()).collect();
    let mut readers = HashMap::new();
    for (at, set) in sets.iter().enumerate() {
        let mut names = vec![];
        set.1.iter().for_each(|d| symbols(d, &mut names));
        for name in names {
            join(&mut joined, *readers.entry(name).or_insert(at), at)
        }
    }
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (at, set) in sets.iter().enumerate() {
        groups.entry(first(&mut joined, at)).or_default().push(set)
    }
    groups.into_values().collect()
}

/// Whether these lengths give all sizes of each set one possible value.
fn one_size(sets: &[&Sizes], lengths: &Lengths) -> Result<bool, Error> {
    for (least, set) in sets {
        let mut size = None;
        for d in set {
            let n = match d.extent(lengths) {
                Err(Error::Invalid(_)) => None, // below zero
                n => n?,
            };
            if n.is_none_or(|n| n < *least) || *size.get_or_insert(n) != n {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
/// Some lengths within their ranges that give all sizes of each set one possible
/// value, or none if there are none.
pub(crate) fn fit(
    sets: &BTreeSet<Sizes>,
    ranges: &Ranges,
    fuel: &mut usize,
) -> Result<Option<Lengths>, Error> {
    let mut search = Search {
        unknowns: 0,
        fuel: std::mem::take(fuel),
    };
    let found = fit_groups(sets, ranges, &mut search);
    *fuel = search.fuel;
    found
}
fn fit_groups(
    sets: &BTreeSet<Sizes>,
    ranges: &Ranges,
    search: &mut Search,
) -> Result<Option<Lengths>, Error> {
    let mut all = Lengths::new();
    for group in groups(sets) {
        // A part of the fuel is left for the second way.
        let part = PART.min(search.fuel);
        search.fuel -= part;
        let found = fit_group(&group, ranges, search);
        search.fuel += part;
        let found = match found {
            Err(Error::Limit) => try_all(&group, ranges, search),
            found => found,
        };
        let Some(lengths) = found? else {
            return Ok(None);
        };
        all.extend(lengths)
    }
    Ok(Some(all))
}
/// Line 3352. A few lengths are a finite question, also with numbers that are too
/// large for the rules.
fn try_all(
    group: &[&Sizes],
    ranges: &Ranges,
    search: &mut Search,
) -> Result<Option<Lengths>, Error> {
    let mut names = vec![];
    let sizes = group.iter().flat_map(|(_, set)| set);
    sizes.for_each(|d| symbols(d, &mut names));
    let range = |name: &str| ranges.get(name).copied().unwrap_or((0, u32::MAX));
    let ends: BTreeMap<_, _> = names.into_iter().map(|name| (name, range(name))).collect();
    let mut count = 1u64;
    for (min, max) in ends.values() {
        count = count.saturating_mul((u64::from(*max) + 1).saturating_sub((*min).into()))
    }
    // Choice. More of them are too many.
    if count > PART as u64 {
        return Err(Error::Limit);
    }
    for mut at in 0..count {
        search.spend(group.iter().map(|(_, set)| set.len()).sum())?;
        let mut lengths = Lengths::new();
        for (name, (min, max)) in &ends {
            let width = u64::from(max - min) + 1;
            lengths.insert(name.to_string(), min + (at % width) as u32);
            at /= width
        }
        if one_size(group, &lengths)? {
            return Ok(Some(lengths));
        }
    }
    Ok(None)
}
fn fit_group(
    group: &[&Sizes],
    ranges: &Ranges,
    search: &mut Search,
) -> Result<Option<Lengths>, Error> {
    let mut builder = Builder {
        search,
        system: System::default(),
        symbols: BTreeMap::new(),
        limits: BTreeMap::new(),
        products: BTreeMap::new(),
        quotients: BTreeMap::new(),
        ranges,
        good: true,
    };
    for (least, set) in group {
        let mut first: Option<Form> = None;
        for d in set {
            let mut form = Form::default();
            builder.size(d, 1, &mut form)?;
            if let Some(first) = &first {
                form.add(first, -1)?;
                builder.rule(&form, Some(0), Some(0))?
            } else {
                // Only what the ranges do not say already.
                let (min, max) = span(d, ranges).unwrap_or((i128::MIN, i128::MAX));
                let least = Some((*least).into()).filter(|&n| min < n);
                let most = Some(u64::MAX.into()).filter(|&n| max > n);
                if least.or(most).is_some() {
                    builder.rule(&form, least, most)?
                }
                first = Some(form)
            }
        }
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
    if !one_size(group, &lengths)? {
        return Err(Error::Limit);
    }
    Ok(Some(lengths))
}
