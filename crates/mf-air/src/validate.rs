//! Validate before allocating a single arena class. All traversal of links is
//! iterative. Dimensions and structured types on the original wire are flat.
use crate::graph::{first, join};
use crate::lengths::{Lengths, Need, Number, Sizes, active, alike, fit, symbols};
use crate::slots::{Conditions, solve};
use crate::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub(crate) type Ranges = HashMap<String, (u32, u32)>;
/// A number and the sizes to multiply it with.
type Count = (i128, Vec<Dim>);
/// Add one more declared range. The answer says whether a value is left.
fn meet(ranges: &mut Ranges, v: &BoundedDim) -> bool {
    let range = ranges.entry(v.name.clone()).or_insert((v.min, v.max));
    *range = (range.0.max(v.min), range.1.min(v.max));
    range.0 <= range.1
}
/// The one set of facts about lengths: those within the declared ranges that give each
/// array sizes from zero to the greatest `u64` and each slot one size (3351, 3471,
/// 4345), and the needs that at least one of these lengths has to meet. It is the set
/// of one design, or of several that are compared.
pub(crate) struct Domain<'a> {
    pub ranges: Ranges,
    /// The sizes that are equal, and each size that some lengths within the ranges
    /// put outside.
    pub limits: Vec<BTreeSet<&'a Dim>>,
    /// The conditions of the operations and arrays that some lengths may break. They
    /// say nothing about whether two sizes are equal.
    pub needs: BTreeSet<Need<'a>>,
    /// Whether the slots or the ranges alone allow no lengths. They have their own
    /// refusal.
    broken: bool,
    /// The limits that name each symbol.
    named: HashMap<&'a str, Vec<usize>>,
    /// The symbols with a finite range (3352): a declared one, or a slot makes the
    /// length the same as a size of such symbols.
    finite: OnceCell<HashSet<&'a str>>,
}
impl<'a> Domain<'a> {
    pub fn new(graph: &'a AirBuilder) -> Self {
        Self::of([graph.conditions()], &[])
    }
    /// From all conditions of each design and the sizes of two of them that are equal.
    fn of(designs: impl IntoIterator<Item = Conditions<'a>>, links: &'a [[Dim; 2]]) -> Self {
        let (mut dims, mut needs) = (vec![], BTreeSet::new());
        let links: BTreeSet<BTreeSet<_>> = links.iter().map(|pair| pair.iter().collect()).collect();
        let mut slots = Ok::<_, Error>(links);
        for design in designs {
            dims.extend(design.dims);
            needs.extend(design.needs);
            slots = slots.and_then(|mut all| {
                all.extend(design.slots?);
                Ok(all)
            })
        }
        let mut ranges = Ranges::new();
        dims.iter().for_each(|d| d.declare(&mut ranges));
        let possible = |d: &Dim| {
            crate::lengths::span(d, &ranges)
                .is_ok_and(|(min, max)| min >= 0 && max <= u64::MAX.into())
        };
        let limits = dims.into_iter().filter(|d| !possible(d));
        let mut limits: BTreeSet<BTreeSet<_>> = limits.map(|d| [d].into()).collect();
        let empty = ranges.values().any(|(min, max)| min > max);
        let broken = empty
            || match &slots {
                Ok(slots) => matches!(solve(slots.clone(), &ranges), Err(Error::Invalid(_))),
                Err(_) => true,
            };
        limits.extend(
            slots
                .unwrap_or_default()
                .into_iter()
                .filter(|set| set.len() > 1),
        );
        let limits: Vec<_> = limits.into_iter().collect();
        let mut named = HashMap::<_, Vec<_>>::new();
        for (at, set) in limits.iter().enumerate() {
            let mut names = vec![];
            set.iter().for_each(|d| symbols(d, &mut names));
            for name in names {
                named.entry(name).or_default().push(at)
            }
        }
        needs.retain(|need| !need.always(&ranges));
        Self {
            ranges,
            limits,
            needs,
            broken,
            named,
            finite: OnceCell::new(),
        }
    }
    /// Whether it says nothing, so all lengths are allowed.
    pub fn free(&self) -> bool {
        self.ranges.is_empty() && self.limits.is_empty() && self.needs.is_empty() && !self.broken
    }
    /// Whether some lengths that it allows meet all needs up to this kind.
    pub fn possible(&self, kinds: usize, fuel: &mut usize) -> Result<bool, Error> {
        if self.broken {
            return Ok(false);
        }
        let limits = self.limits.iter();
        let limits = limits.map(|set| Sizes::from(0, set.clone())).collect();
        let needs = self.needs.iter().filter(|need| need.kind() <= kinds);
        crate::lengths::meet(&limits, &needs.cloned().collect(), &self.ranges, fuel)
    }
    /// Some lengths that it allows, if there are any.
    fn allowed(&self, fuel: &mut usize) -> Result<Option<Lengths>, Error> {
        if self.broken {
            return Ok(None);
        }
        let limits = self.limits.iter();
        let limits = limits.map(|set| Sizes::from(0, set.clone())).collect();
        fit(&limits, None, &self.ranges, fuel)
    }
    /// The greatest lengths, if they make all of these sizes and the number positive.
    fn greatest(&self, dims: &[&Dim], number: Option<&Number>) -> Result<Option<Lengths>, Error> {
        let mut names = number.map_or(vec![], Number::symbols);
        dims.iter().for_each(|d| symbols(d, &mut names));
        let length = |name: &str| self.ranges.get(name).map_or(u32::MAX, |range| range.1);
        let lengths = names.into_iter().map(|name| (name.into(), length(name)));
        let lengths = lengths.collect();
        let sizes = dims.iter().map(|&d| Number(vec![(1, vec![d])]));
        for number in sizes.collect::<Vec<_>>().iter().chain(number) {
            if number.value(&lengths)?.is_none_or(|n| n < 1) {
                return Ok(None);
            }
        }
        Ok(Some(lengths))
    }
    /// Whether all lengths in this size have a finite range (3352). What is known is
    /// kept, and each new symbol is told once to the sizes that name it, so the order
    /// of the questions and of the slots does not count.
    fn finite(&self, d: &Dim) -> bool {
        let finite = self.finite.get_or_init(|| {
            // The other symbols of each size in a slot that are not known yet.
            let mut open = vec![];
            let mut readers = HashMap::<_, Vec<_>>::new();
            let mut todo: Vec<_> = vec![];
            for (at, set) in self.limits.iter().enumerate() {
                for d in set.iter().filter(|_| set.len() > 1) {
                    let mut names = vec![];
                    symbols(d, &mut names);
                    let names: HashSet<_> = names.into_iter().collect();
                    let place = open.len();
                    open.push((at, names.len()));
                    names
                        .iter()
                        .for_each(|&name| readers.entry(name).or_default().push(place));
                    todo.extend(names.into_iter().filter(|&n| self.ranges.contains_key(n)));
                }
            }
            let mut finite = HashSet::new();
            let mut ready: Vec<_> = open.iter().filter(|x| x.1 == 0).map(|x| x.0).collect();
            loop {
                if let Some(at) = ready.pop() {
                    // One finite size makes the ones that are a length alone finite.
                    let names = self.limits[at].iter().filter_map(|d| match d {
                        Dim::Var(name) => Some(name.as_str()),
                        _ => None,
                    });
                    todo.extend(names.filter(|name| !finite.contains(name)))
                } else if let Some(name) = todo.pop() {
                    if finite.insert(name) {
                        for &place in readers.get(name).into_iter().flatten() {
                            let (at, left) = &mut open[place];
                            *left -= 1;
                            if *left == 0 {
                                ready.push(*at)
                            }
                        }
                    }
                } else {
                    return finite;
                }
            }
        });
        let mut names = vec![];
        symbols(d, &mut names);
        let known = |name: &&str| self.ranges.contains_key(*name) || finite.contains(*name);
        names.iter().all(known)
    }
    /// The limits that have to do with these sizes, also through other limits.
    fn around<'d>(
        &'d self,
        mut todo: Vec<&'d str>,
        fuel: &mut usize,
    ) -> Result<Vec<&'d BTreeSet<&'a Dim>>, Error> {
        let (mut names, mut found) = (HashSet::new(), BTreeSet::new());
        while let Some(name) = todo.pop() {
            if !names.insert(name) {
                continue;
            }
            for &at in self.named.get(name).into_iter().flatten() {
                *fuel = fuel.checked_sub(1).ok_or(Error::Limit)?;
                if found.insert(at) {
                    let set = self.limits[at].iter();
                    set.for_each(|d| symbols(d, &mut todo))
                }
            }
        }
        Ok(found.into_iter().map(|at| &self.limits[at]).collect())
    }
}
/// The lengths that a graph allows, read when a shape needs them. A check of the
/// types goes on row by row, so the range that makes a size zero may come later.
pub(crate) struct Declared<'a> {
    graph: Option<&'a AirBuilder>,
    domain: OnceCell<Domain<'a>>,
    /// Lengths that the graph allows, from the answers so far. They answer most
    /// questions that come later.
    found: RefCell<Lengths>,
    /// The numbers of elements that are the same. Each is proven once.
    equal: RefCell<HashSet<[Count; 2]>>,
    /// Choice of fuel, for all shapes of the graph.
    fuel: Cell<usize>,
}
impl<'a> Declared<'a> {
    pub fn new(graph: &'a AirBuilder) -> Self {
        Self::with(Some(graph), OnceCell::new())
    }
    /// The same for facts that are known.
    fn known(domain: Domain<'a>) -> Self {
        Self::with(None, domain.into())
    }
    fn with(graph: Option<&'a AirBuilder>, domain: OnceCell<Domain<'a>>) -> Self {
        Self {
            graph,
            domain,
            found: RefCell::default(),
            equal: RefCell::default(),
            fuel: Cell::new(1 << 22),
        }
    }
    /// Take this much fuel, if there is enough.
    pub fn spend(&self, work: usize) -> Option<()> {
        self.fuel.set(self.fuel.get().checked_sub(work)?);
        Some(())
    }
    pub fn domain(&self) -> &Domain<'a> {
        self.domain.get_or_init(|| {
            let none = || Domain::of([], &[]);
            self.graph.map_or_else(none, Domain::new)
        })
    }
    /// Lines 3351, 4344. Whether one of these sizes is zero, whatever the lengths
    /// are: it is the number zero, or no lengths that the graph allows make all of
    /// them positive. A graph that allows none has another mistake.
    pub fn zero<'d>(&self, dims: impl IntoIterator<Item = &'d Dim>) -> Result<bool, Error> {
        let mut open = vec![];
        for d in dims {
            match d.extent(&Default::default()) {
                Ok(Some(0)) => return Ok(true),
                Ok(None) => open.push(d),
                _ => (),
            }
        }
        if open.is_empty() {
            return Ok(false);
        }
        let positive = |d: &&Dim| matches!(d.extent(&self.found.borrow()), Ok(Some(1..)));
        let domain = self.domain();
        if domain.broken || open.iter().all(positive) {
            return Ok(false);
        }
        Ok(match self.positive(&open, None)? {
            Ok(lengths) => {
                self.found.borrow_mut().extend(lengths);
                false
            }
            Err(allowed) => allowed,
        })
    }
    /// Some lengths that make these sizes and the number positive, or whether the limits
    /// allow any.
    fn positive(
        &self,
        dims: &[&Dim],
        number: Option<&Number>,
    ) -> Result<Result<Lengths, bool>, Error> {
        let mut fuel = self.fuel.get();
        let found = self.positive_with(dims, number, &mut fuel);
        self.fuel.set(fuel);
        found
    }
    fn positive_with(
        &self,
        dims: &[&Dim],
        number: Option<&Number>,
        fuel: &mut usize,
    ) -> Result<Result<Lengths, bool>, Error> {
        let domain = self.domain();
        let mut names = number.map_or(vec![], Number::symbols);
        dims.iter().for_each(|d| symbols(d, &mut names));
        let limits = domain.around(names, fuel)?;
        // Without a limit any lengths do. The greatest ones answer most questions.
        if limits.is_empty()
            && let Ok(Some(lengths)) = domain.greatest(dims, number)
        {
            return Ok(Ok(lengths));
        }
        let sets = |least| -> BTreeSet<_> {
            let limits = limits.iter();
            limits.map(|&set| Sizes::from(least, set.clone())).collect()
        };
        let ask = |least, fuel: &mut usize| {
            let mut sets = sets(least);
            sets.extend(dims.iter().map(|&d| Sizes::from(1, [d].into())));
            fit(&sets, number, &domain.ranges, fuel)
        };
        // If all sizes can be positive, one answer is enough for all questions.
        let mut part = *fuel / 2;
        *fuel -= part;
        let all = ask(1, &mut part);
        *fuel += part;
        if let Ok(Some(lengths)) = all {
            return Ok(Ok(lengths));
        }
        if let Some(lengths) = ask(0, fuel)? {
            return Ok(Ok(lengths));
        }
        Ok(Err(fit(&sets(0), None, &domain.ranges, fuel)?.is_some()))
    }
    /// Lengths that the graph allows and that make this number positive, if there are
    /// any.
    fn above(&self, number: &Number) -> Result<Option<Lengths>, Error> {
        if self.domain().broken {
            return Err(Error::Limit);
        }
        match self.positive(&[], Some(number))? {
            Ok(lengths) => Ok(Some(lengths)),
            Err(true) => Ok(None),
            // Without any lengths, nothing about a size follows.
            Err(false) => Err(Error::Limit),
        }
    }
    /// The same for the first size less than the other one.
    fn less(&self, a: &Dim, b: &Dim) -> Result<Option<Lengths>, Error> {
        self.above(&Number(vec![(1, vec![b]), (-1, vec![a])]))
    }
    /// Lines 3351, 3382. Whether two numbers of elements, each a number and the sizes
    /// to multiply it with, are the same for all lengths that the graph allows. What
    /// needs too much work is not. Only lengths with a finite range are multiplied
    /// with each other (3352, 3353).
    pub fn same(&self, (n, a): (i128, &[Dim]), (m, b): (i128, &[Dim])) -> bool {
        let question = [(n, a.to_vec()), (m, b.to_vec())];
        if self.equal.borrow().contains(&question) {
            return true;
        }
        let mut all = [a, b].into_iter().filter(|dims| dims.len() > 1).flatten();
        if !all.all(|d| self.domain().finite(d)) {
            return false;
        }
        let none = |sign: i128| {
            let (n, m) = (sign * n, -sign * m);
            let gap = Number(vec![(n, a.iter().collect()), (m, b.iter().collect())]);
            matches!(self.above(&gap), Ok(None))
        };
        let same = none(1) && none(-1);
        if same {
            self.equal.borrow_mut().insert(question);
        }
        same
    }
    /// One name for all of these sizes that are the same, a number if they are one.
    /// The sizes of one slot are. Of the others, only those need a proof that have
    /// the same value for the lengths in `samples`.
    fn names(&self, dims: BTreeSet<&Dim>) -> HashMap<Dim, Dim> {
        let domain = self.domain();
        let mut fuel = self.fuel.get();
        let found = domain.allowed(&mut fuel);
        self.fuel.set(fuel);
        if found == Ok(None) {
            return HashMap::new();
        }
        // The first one of a group gives the name. The order is always the same.
        let mut dims: Vec<_> = dims.into_iter().collect();
        dims.sort_by_key(|d| match d {
            Dim::Lit(_) => 0,
            Dim::Var(name) if domain.ranges.contains_key(name) => 1,
            Dim::Var(_) => 2,
            _ => 3,
        });
        let place: HashMap<_, _> = dims.iter().zip(0..).map(|(&d, i)| (d, i)).collect();
        let mut group: Vec<_> = (0..dims.len()).collect();
        for set in &domain.limits {
            let mut places = set.iter().filter_map(|d| place.get(d));
            if let Some(&one) = places.next() {
                places.for_each(|&other| join(&mut group, one, other))
            }
        }
        let (mut one, mut ones) = (HashMap::new(), vec![]);
        for (i, &d) in dims.iter().enumerate() {
            one.entry(first(&mut group, i)).or_insert_with(|| {
                ones.push(d);
                d
            });
        }
        let proved = match found {
            Ok(Some(lengths)) => self.proved(ones, lengths),
            _ => HashMap::new(),
        };
        let mut names = HashMap::new();
        for (i, &d) in dims.iter().enumerate() {
            let one = one[&first(&mut group, i)];
            let name = proved.get(one).unwrap_or(one).clone();
            if !matches!(d, Dim::Lit(_)) && *d != name {
                names.insert(d.clone(), name);
            }
        }
        names
    }
    /// The same for sizes that no slot has together, with a proof for each.
    fn proved<'d>(&self, dims: Vec<&'d Dim>, lengths: Lengths) -> HashMap<&'d Dim, Dim> {
        let mut names = HashMap::new();
        // No limit has to do with the other lengths, so they are free.
        let mut free = vec![];
        dims.iter().for_each(|d| symbols(d, &mut free));
        let any = |least: bool| {
            let mut lengths = lengths.clone();
            for (&name, i) in free.iter().zip(0..) {
                lengths.entry(name.into()).or_insert_with(|| {
                    let range = self.domain().ranges.get(name).copied();
                    let (min, max) = range.unwrap_or((i, u32::MAX - i));
                    if least { min } else { max }
                });
            }
            lengths
        };
        let mut samples = vec![any(false), any(true)];
        let mut groups = vec![(dims, 0)];
        while let Some((group, at)) = groups.pop() {
            if let Some(sample) = samples.get(at) {
                if self.spend(group.len()).is_none() {
                    return names;
                }
                let mut parts = BTreeMap::<_, Vec<_>>::new();
                for d in group {
                    let size = d.extent(sample).ok().flatten();
                    parts.entry(size).or_default().push(d)
                }
                groups.extend(parts.into_values().map(|part| (part, at + 1)));
                continue;
            }
            let size = |sample| group[0].extent(sample).ok().flatten();
            let number = size(&samples[0]).and_then(|n| u32::try_from(n).ok());
            let number = number
                .filter(|&n| samples.iter().all(|s| size(s) == Some(n.into())))
                .map(Dim::Lit)
                .filter(|n| matches!(self.less(n, group[0]), Ok(None)))
                .filter(|n| matches!(self.less(group[0], n), Ok(None)));
            let name = number.unwrap_or_else(|| group[0].clone());
            for &d in &group {
                let other = match self.less(&name, d) {
                    Ok(None) => self.less(d, &name),
                    other => other,
                };
                match other {
                    Ok(None) => {
                        names.insert(d, name.clone());
                    }
                    Ok(Some(lengths)) => {
                        let mut sample = samples[0].clone();
                        sample.extend(lengths);
                        samples.push(sample);
                        groups.push((group, at));
                        break;
                    }
                    Err(_) => return names,
                }
            }
        }
        names
    }
    /// Whether an array has no elements. A question that needs too much work leaves
    /// this open.
    pub fn empty(&self, dims: &[Dim]) -> bool {
        self.zero(dims) == Ok(true)
    }
    /// Whether some lengths that the graph allows make an array one without elements.
    /// It is not one if that needs too much work.
    fn may_be_empty(&self, dims: &[Dim]) -> bool {
        let domain = self.domain();
        let zero = |d: &Dim| {
            let mut names = vec![];
            symbols(d, &mut names);
            let mut fuel = self.fuel.get();
            let found = domain.around(names, &mut fuel).and_then(|limits| {
                let sets = limits.into_iter().map(|set| Sizes::from(0, set.clone()));
                let (least, most, dims) = (0, 0, [d].into());
                let sets = sets.chain([Sizes { least, most, dims }]).collect();
                fit(&sets, None, &domain.ranges, &mut fuel)
            });
            self.fuel.set(fuel);
            matches!(found, Ok(Some(_)))
        };
        !domain.broken && dims.iter().any(zero)
    }
}
/// What a design has in common with the first one of a comparison (3351, 3382). Only a
/// row or a port that both have proves it.
#[derive(Clone, Default)]
pub(crate) struct Links {
    /// The names that are the ones of the first design.
    names: HashSet<String>,
    /// Equal sizes, each as the first design and as this one writes it.
    sizes: BTreeSet<[Dim; 2]>,
    /// The lengths that the ranges of each of the two designs fix.
    fixed: [Lengths; 2],
    /// Choice of fuel, for all proofs.
    fuel: usize,
}
impl Links {
    pub fn new(first: &AirBuilder, own: &AirBuilder) -> Self {
        let fixed = [first, own].map(|graph| {
            let mut ranges = Ranges::new();
            graph.dims().iter().for_each(|d| d.declare(&mut ranges));
            let one = ranges.into_iter().filter(|(_, (min, max))| min == max);
            one.map(|(name, (n, _))| (name, n)).collect()
        });
        Self {
            fixed,
            fuel: 1 << 22,
            ..Self::default()
        }
    }
    /// A size in a row that both designs have. Its names are the same in both. One that
    /// cancels out says nothing.
    pub fn row(&mut self, d: &Dim) {
        let names = active(d, &mut self.fuel).into_iter();
        self.names.extend(names.map(String::from))
    }
    /// One port of both designs. Where both write the same size, this size is equal, and
    /// no more than that: a sum does not say that its parts are the same.
    pub fn port(&mut self, first: &Type, own: &Type) {
        if !first.compatible_by(own, &|_, _| true) {
            return;
        }
        let [mut a, mut b] = [vec![], vec![]];
        first.dims(&mut a);
        own.dims(&mut b);
        for (a, b) in a.into_iter().zip(b) {
            match (a, b) {
                (Dim::Lit(_), Dim::Lit(_)) => continue,
                (Dim::Var(a), Dim::Var(b)) if a == b => {
                    self.names.insert(a.clone());
                    continue;
                }
                _ => (),
            }
            // A design may also write the length that its range fixes.
            let [x, y] = [(a, 0), (b, 1)].map(|(d, i)| {
                let mut d = d.clone();
                d.specialize(&self.fixed[i]);
                d
            });
            let fixed = alike(&x, &y, &mut self.fuel);
            if fixed || alike(a, b, &mut self.fuel) {
                self.sizes.insert([a.clone(), b.clone()]);
            }
            if fixed {
                self.sizes.insert([x, y]);
            }
        }
    }
}
/// Lines 3351, 3382, 3471. Several designs, to compare the types in one with those in
/// another one. Each has its own lengths, but for its links to the first one. All of
/// their facts hold together, and two sizes are the same if they are for all lengths
/// that these facts allow.
pub(crate) struct Between<'a> {
    parts: Vec<Part<'a>>,
    names: OnceCell<HashMap<Dim, Dim>>,
}
pub(crate) struct Part<'a> {
    pub graph: &'a AirBuilder,
    /// More sizes to compare. They say nothing about the lengths.
    pub dims: Vec<&'a Dim>,
    pub links: Links,
}
/// The designs, each with its own names, and the sizes that are equal in two of them.
struct Joined {
    graphs: Vec<AirBuilder>,
    links: Vec<[Dim; 2]>,
}
impl Joined {
    fn domain(&self) -> Domain<'_> {
        Domain::of(self.graphs.iter().map(AirBuilder::conditions), &self.links)
    }
}
impl<'a> Between<'a> {
    pub fn new(parts: Vec<Part<'a>>) -> Self {
        Self {
            parts,
            names: OnceCell::new(),
        }
    }
    /// This size with the names of its part. No two parts have such a name together,
    /// but for those that a link has.
    fn name(&self, part: usize, d: &Dim) -> Dim {
        let names = &self.parts[part].links.names;
        d.renamed(&|name| {
            let part = if names.contains(name) { 0 } else { part };
            format!("{part}:{name}")
        })
    }
    fn joined(&self) -> Result<Joined, Error> {
        let (mut graphs, mut links) = (vec![], vec![]);
        for (i, part) in self.parts.iter().enumerate() {
            let own = |d: &mut Dim| *d = self.name(i, d);
            graphs.push(part.graph.with_sizes(&own, None)?);
            let sizes = part.links.sizes.iter();
            links.extend(sizes.map(|[a, b]| [self.name(0, a), self.name(i, b)]))
        }
        Ok(Joined { graphs, links })
    }
    /// Whether some lengths meet all conditions of all these designs, so that one run
    /// may have them.
    pub fn possible(&self) -> Result<bool, Error> {
        // Each design has passed with this much alone.
        let mut fuel = self.parts.len() << 22;
        let mut ask = |parts: &Self, part: usize| {
            let mut part = fuel / part;
            fuel -= part;
            let found = parts.joined()?.domain().possible(Need::ALL, &mut part);
            fuel += part;
            found
        };
        // Lengths with the same names in an equal size are the easier question, and
        // they make it equal. Only their absence says nothing.
        if self.parts.iter().any(|part| !part.links.sizes.is_empty()) {
            let parts = self.parts.iter().map(|part| {
                let mut links = part.links.clone();
                let sizes = std::mem::take(&mut links.sizes);
                sizes.iter().flatten().for_each(|d| links.row(d));
                Part {
                    graph: part.graph,
                    dims: vec![],
                    links,
                }
            });
            if ask(&Between::new(parts.collect()), 2) == Ok(true) {
                return Ok(true);
            }
        }
        ask(self, 1)
    }
    /// Whether a type of one part is the same as a type of another one.
    pub fn same(&self, [i, j]: [usize; 2], a: &Type, b: &Type) -> bool {
        a.compatible_by(b, &|a, b| {
            // A link says it, also if the designs together allow no lengths. That has its
            // own refusal.
            let links = &self.parts[j].links.sizes;
            if i == 0 && !links.is_empty() && links.contains(&[a.clone(), b.clone()]) {
                return true;
            }
            let (a, b) = (self.name(i, a), self.name(j, b));
            a.equivalent(&b) || {
                let names = self.names.get_or_init(|| {
                    let Ok(joined) = self.joined() else {
                        return HashMap::new();
                    };
                    let mut dims: BTreeSet<_> =
                        joined.graphs.iter().flat_map(AirBuilder::dims).collect();
                    let parts = self.parts.iter().enumerate();
                    let more = parts.flat_map(|(i, p)| p.dims.iter().map(move |d| (i, d)));
                    let more: Vec<_> = more.map(|(i, d)| self.name(i, d)).collect();
                    dims.extend(joined.links.iter().flatten().chain(&more));
                    Declared::known(joined.domain()).names(dims)
                });
                let name = |d| names.get(d).unwrap_or(d);
                name(&a).equivalent(name(&b))
            }
        })
    }
}

impl Type {
    pub(crate) fn dims<'a>(&'a self, out: &mut Vec<&'a Dim>) {
        match self {
            Type::Tensor(_, dims) => out.extend(dims),
            Type::Tuple(ts) => ts.iter().for_each(|t| t.dims(out)),
            Type::State(t) | Type::Set(t) | Type::Dist(t) => t.dims(out),
            _ => (),
        }
    }
    /// Check this type of a graph and add its ranges to those before it.
    pub(crate) fn check(
        &self,
        require_floor: bool,
        ranges: &mut Ranges,
        declared: &Declared,
    ) -> Result<(), Error> {
        match self {
            Type::Scalar(p) | Type::Tensor(p, _) => {
                let selected = p.selected()?;
                if require_floor
                    && selected.floating()
                    && p.floor.is_none()
                    && selected.with_floor(DType::F32)? != selected
                {
                    return Err(Error::Invalid(
                        "declare the floating state or accumulation floor",
                    ));
                }
                if p.unit.as_ref().is_some_and(|s| s.is_empty()) {
                    return Err(Error::Invalid("supply a unit or omit the field"));
                }
                if let Type::Tensor(_, dims) = self {
                    // 4344. One zero is enough, wherever it stands.
                    let mut empty = false;
                    let mut volume = 1usize;
                    for d in dims {
                        let mut pending = vec![d];
                        while let Some(part) = pending.pop() {
                            match part {
                                Dim::Var(v) if v.is_empty() => {
                                    return Err(Error::Invalid("name the symbolic dimension"));
                                }
                                Dim::Add(a, b) => pending.extend([&**a, &**b]),
                                Dim::Scale(_, a) | Dim::FloorDiv(a, _) | Dim::Mod(a, _) => {
                                    pending.push(a)
                                }
                                Dim::Product(a, b)
                                    if [a, b]
                                        .iter()
                                        .any(|x| x.min > x.max || x.name.is_empty()) =>
                                {
                                    return Err(Error::Invalid(
                                        "bind each product factor to a finite ordered range",
                                    ));
                                }
                                Dim::Product(a, b) => {
                                    for v in [a, b] {
                                        if !meet(ranges, v) {
                                            return Err(Error::Invalid(
                                                "dimension ranges have no common value",
                                            ));
                                        }
                                    }
                                }
                                _ => (),
                            }
                        }
                        if let Some(n) = d.extent(&Default::default())?
                            && !empty
                        {
                            let n = usize::try_from(n).ok();
                            match n.and_then(|n| volume.checked_mul(n)) {
                                Some(n) => volume = n,
                                None if declared.may_be_empty(dims) => empty = true,
                                None => return Err(Error::Limit),
                            }
                        }
                    }
                    let bytes = usize::from(selected.bits()).div_ceil(8);
                    if !empty && volume.checked_mul(bytes).is_none() && !declared.may_be_empty(dims)
                    {
                        return Err(Error::Limit);
                    }
                }
            }
            Type::Key(s, v)
                if *v != 1 || !matches!(s.as_str(), "threefry2x32" | "rbg" | "unsafe_rbg") =>
            {
                return Err(Error::Invalid("use a known key schema and version"));
            }
            Type::Token(s) if s.is_empty() => return Err(Error::Invalid("name the token channel")),
            Type::Tuple(ts) => {
                for t in ts {
                    t.check(require_floor, ranges, declared)?
                }
            }
            Type::State(t) => t.check(true, ranges, declared)?,
            Type::Set(t) | Type::Dist(t) if t.linear() || t.contains_state() => {
                return Err(Error::Invalid("use an explicit resource port"));
            }
            Type::Set(t) | Type::Dist(t) => t.check(require_floor, ranges, declared)?,
            _ => (),
        }
        Ok(())
    }
}

impl Row {
    /// All types that the row names.
    pub(crate) fn types(&self) -> impl Iterator<Item = &Type> {
        let (params, op) = match &self.kind {
            Kind::Region(params) => (&params[..], None),
            Kind::Op(op) => (&[][..], Some(op)),
        };
        let boundary = op.and_then(|op| op.opaque.as_ref());
        let inputs = boundary.into_iter().flat_map(|boundary| &boundary.inputs);
        params.iter().chain(op.map(|op| &op.ty)).chain(inputs)
    }
    /// The number of steps of a scan.
    pub(crate) fn steps(&self) -> Option<&Dim> {
        match &self.kind {
            Kind::Op(op) => match &op.control {
                Some(Control::Scan { steps, .. }) => Some(steps),
                _ => None,
            },
            _ => None,
        }
    }
}
impl AirBuilder {
    pub fn validate(&self, root: usize) -> Result<(), Error> {
        self.checked(root).map(drop)
    }

    pub(crate) fn check_graph(&self) -> Result<(), Error> {
        self.check_rows()?;
        self.check_slots()?;
        self.check_lengths()
    }
    pub(crate) fn check_slots(&self) -> Result<(), Error> {
        solve(self.slot_sizes()?, &self.ranges()?)
    }
    /// All rules but the one on the slots, which binds the rows of one design.
    pub(crate) fn check_rows(&self) -> Result<(), Error> {
        let declared = Declared::new(self);
        let resolved = self.resolved(&declared)?;
        if let Err(e) = resolved.check_resolved_ports(&declared) {
            // Lines 3351, 3382. The types may still agree by what the ranges and the
            // slots say about their sizes. This is the only way that needs a proof.
            let equal = Declared::new(self);
            let names = equal.names(self.dims().into_iter().chain(resolved.dims()).collect());
            if names.is_empty() {
                return Err(e);
            }
            let size = |d: &mut Dim| {
                if let Some(name) = names.get(d) {
                    *d = name.clone()
                }
            };
            let named = resolved.with_sizes(&size, Some(&declared)).map_err(|_| e)?;
            named.check_resolved_ports(&declared)?
        }
        self.check_opaque()
    }

    /// All sizes that the graph names.
    pub(crate) fn dims(&self) -> Vec<&Dim> {
        let mut dims = vec![];
        for row in &self.rows {
            row.types().for_each(|t| t.dims(&mut dims));
            dims.extend(row.steps())
        }
        dims
    }
    /// The declared range of each symbol, after a check of every type.
    pub(crate) fn ranges(&self) -> Result<Ranges, Error> {
        self.checked_ranges(&Declared::new(self))
    }
    fn checked_ranges(&self, declared: &Declared) -> Result<Ranges, Error> {
        let mut ranges = Ranges::new();
        for row in &self.rows {
            match &row.kind {
                Kind::Region(params) => {
                    for t in params {
                        t.check(false, &mut ranges, declared)?
                    }
                }
                Kind::Op(op) => {
                    op.ty.check(
                        matches!(op.role, Role::State(_) | Role::Decay | Role::RuleState)
                            || op.def.numerics.sums(),
                        &mut ranges,
                        declared,
                    )?;
                    if let Some(Control::Scan { steps, .. }) = &op.control {
                        Type::f32([steps.clone()]).check(false, &mut ranges, declared)?
                    }
                    if let Some(boundary) = &op.opaque {
                        for t in &boundary.inputs {
                            t.check(false, &mut ranges, declared)?
                        }
                    }
                }
            }
        }
        Ok(ranges)
    }

    // Collect the entire constraint set before checking any use. Specialize
    // only the validation copy, preserving the original identity preimage.
    pub(crate) fn resolved_types(&self) -> Result<std::borrow::Cow<'_, Self>, Error> {
        self.resolved(&Declared::new(self))
    }
    fn resolved(&self, declared: &Declared) -> Result<std::borrow::Cow<'_, Self>, Error> {
        let pins: std::collections::BTreeMap<_, _> = self
            .checked_ranges(declared)?
            .into_iter()
            .filter_map(|(name, (lo, hi))| (lo == hi).then_some((name, lo)))
            .collect();
        if pins.is_empty() {
            return Ok(std::borrow::Cow::Borrowed(self));
        }
        let resolved = self.with_sizes(&|d: &mut Dim| d.specialize(&pins), Some(declared))?;
        Ok(std::borrow::Cow::Owned(resolved))
    }
    /// The same rows with other words for their sizes. The new types are checked if
    /// there is something to check them with.
    fn with_sizes(
        &self,
        size: &impl Fn(&mut Dim),
        declared: Option<&Declared>,
    ) -> Result<Self, Error> {
        let mut graph = self.clone();
        for row in &mut graph.rows {
            match &mut row.kind {
                Kind::Region(params) => {
                    for t in params {
                        t.with_sizes(size, declared)?
                    }
                }
                Kind::Op(op) => {
                    op.ty.with_sizes(size, declared)?;
                    if let Some(Control::Scan { steps, .. }) = &mut op.control {
                        size(steps)
                    }
                    if let Some(boundary) = &mut op.opaque {
                        for t in &mut boundary.inputs {
                            t.with_sizes(size, declared)?
                        }
                    }
                }
            }
        }
        Ok(graph)
    }

    fn check_resolved_ports(&self, declared: &Declared) -> Result<(), Error> {
        let mut defs = HashMap::new();
        let mut ranges = Ranges::new();
        for row in &self.rows {
            let (children, operands) = row.links.split_at(row.regions);
            let mut args = vec![];
            for &j in operands {
                args.push(self.value_type(j)?)
            }
            for &r in children {
                if !matches!(self.rows[r].kind, Kind::Region(_)) {
                    return Err(Error::Invalid("pass a region on the child port"));
                }
            }
            let Kind::Op(op) = &row.kind else {
                if row.derivative.is_some() || row.regions != 0 {
                    return Err(Error::Invalid("regions may only yield values"));
                }
                continue;
            };
            let d = &op.def;
            if d.name.is_empty() || d.rule.is_empty() || d.effect.is_empty() {
                return Err(Error::Invalid(
                    "supply the operation name, type rule and effects",
                ));
            }
            if let Some(old) = defs.insert((&d.name, d.version), d) {
                old.check_registration(d)?
            }
            self.check_ports(row, op, &args, &mut ranges, declared)?;
        }
        self.check_classes()?;
        self.trace()?;
        Ok(())
    }
}

impl Type {
    pub(crate) fn contains_key(&self) -> bool {
        match self {
            Type::Key(..) => true,
            Type::Tuple(v) => v.iter().any(Type::contains_key),
            Type::State(t) | Type::Set(t) | Type::Dist(t) => t.contains_key(),
            _ => false,
        }
    }
    pub(crate) fn contains_state(&self) -> bool {
        match self {
            Type::State(_) => true,
            Type::Tuple(v) => v.iter().any(Type::contains_state),
            Type::Set(t) | Type::Dist(t) => t.contains_state(),
            _ => false,
        }
    }
}

impl Type {
    fn with_sizes(
        &mut self,
        size: &impl Fn(&mut Dim),
        declared: Option<&Declared>,
    ) -> Result<(), Error> {
        match self {
            Self::Tuple(ts) => {
                for t in ts {
                    t.with_sizes(size, declared)?
                }
            }
            Self::Tensor(_, dims) => dims.iter_mut().for_each(size),
            Self::Set(t) | Self::Dist(t) | Self::State(t) => t.with_sizes(size, declared)?,
            _ => (),
        }
        declared.map_or(Ok(()), |declared| {
            self.check(false, &mut Ranges::new(), declared)
        })
    }
}
impl Dim {
    pub(crate) fn renamed(&self, name: &impl Fn(&str) -> String) -> Self {
        let part = |d: &Self| Box::new(d.renamed(name));
        let range = |v: &BoundedDim| BoundedDim {
            name: name(&v.name),
            ..v.clone()
        };
        match self {
            Self::Lit(n) => Self::Lit(*n),
            Self::Var(v) => Self::Var(name(v)),
            Self::Add(a, b) => Self::Add(part(a), part(b)),
            Self::Scale(n, a) => Self::Scale(*n, part(a)),
            Self::FloorDiv(a, n) => Self::FloorDiv(part(a), *n),
            Self::Mod(a, n) => Self::Mod(part(a), *n),
            Self::Product(a, b) => Self::Product(range(a), range(b)),
        }
    }
    fn declare(&self, ranges: &mut Ranges) {
        match self {
            Self::Product(a, b) => [a, b].into_iter().for_each(|v| {
                meet(ranges, v);
            }),
            Self::Add(a, b) => {
                a.declare(ranges);
                b.declare(ranges)
            }
            Self::Scale(_, x) | Self::Mod(x, _) | Self::FloorDiv(x, _) => x.declare(ranges),
            _ => (),
        }
    }
    fn specialize(&mut self, pins: &std::collections::BTreeMap<String, u32>) {
        match self {
            Self::Var(n) => {
                if let Some(value) = pins.get(n) {
                    *self = Self::Lit(*value)
                }
            }
            Self::Product(a, b) => {
                let (factor, other) = match (pins.get(&a.name), pins.get(&b.name)) {
                    (Some(&x), Some(&y)) => (x, Self::Lit(y)),
                    (Some(&x), None) => (x, Self::Var(b.name.clone())),
                    (None, Some(&y)) => (y, Self::Var(a.name.clone())),
                    _ => return,
                };
                *self = match factor {
                    0 => Self::Lit(0),
                    1 => other,
                    _ => Self::Scale(i64::from(factor), Box::new(other)),
                };
            }
            Self::Add(a, b) => {
                a.specialize(pins);
                b.specialize(pins)
            }
            Self::Scale(_, x) | Self::Mod(x, _) | Self::FloorDiv(x, _) => x.specialize(pins),
            _ => (),
        }
    }
}
