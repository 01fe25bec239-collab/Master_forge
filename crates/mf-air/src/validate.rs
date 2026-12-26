//! Validate before allocating a single arena class. All traversal of links is
//! iterative. Dimensions and structured types on the original wire are flat.
use crate::graph::{first, join};
use crate::lengths::{Answer, Lengths, Need, Number, Sizes, fit, symbols};
use crate::slots::{Conditions, solve};
use crate::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::num::NonZeroU64;

pub(crate) type Ranges = HashMap<String, (u32, u32)>;
/// The range that a name gets from the ranges of two designs.
type Choose = fn([&Ranges; 2], &str) -> Option<(u32, u32)>;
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
}
/// A graph for its checks only: each size is in its normal form, so how it is written has no
/// effect. The rows that are kept stay as they are written, and so do the declared ranges.
pub(crate) struct Plain<'a> {
    written: &'a AirBuilder,
    /// Nothing if it is the same one.
    normal: OnceCell<Option<AirBuilder>>,
}
impl<'a> Plain<'a> {
    pub fn new(written: &'a AirBuilder) -> Self {
        let normal = OnceCell::new();
        Self { written, normal }
    }
    /// The same rules on the sizes as they are written.
    fn written(written: &'a AirBuilder) -> Self {
        let normal = None.into();
        Self { written, normal }
    }
    /// Whether some size has another form here than it is written in.
    fn changed(&self) -> bool {
        !std::ptr::eq(self.graph(), self.written)
    }
    pub fn graph(&self) -> &AirBuilder {
        let normal = self.normal.get_or_init(|| {
            let dims = self.written.dims();
            let changed = dims.iter().any(|d| !d.is_normal());
            let normal = || self.written.with_sizes(&|d| *d = d.plain(), None).ok();
            changed.then(normal).flatten()
        });
        normal.as_ref().unwrap_or(self.written)
    }
}
impl<'a> Domain<'a> {
    pub fn new(plain: &'a Plain) -> Self {
        Self::of([plain.graph().conditions()], &[], plain.written.declared())
    }
    /// From all conditions of each design, the sizes of two of them that are equal, and
    /// the ranges of all.
    fn of(
        designs: impl IntoIterator<Item = Conditions<'a>>,
        links: &'a [[Dim; 2]],
        ranges: Ranges,
    ) -> Self {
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
        let limits = dims.into_iter().filter(|d| !always(d, &ranges));
        let mut limits: BTreeSet<BTreeSet<_>> = limits.map(|d| [d].into()).collect();
        let empty = ranges.values().any(|(min, max)| min > max);
        let broken = empty
            || match &slots {
                Ok(slots) => match solve(slots.clone(), &ranges) {
                    Ok(()) => false,
                    // Each question that comes later has the same limits, so it has no
                    // answer either.
                    Err(Error::Limit) => false,
                    Err(_) => true,
                },
                Err(_) => true,
            };
        limits.extend(
            slots
                .unwrap_or_default()
                .into_iter()
                .filter(|set| set.len() > 1),
        );
        needs.retain(|need| !need.always(&ranges));
        Self::with(ranges, limits.into_iter().collect(), needs, broken)
    }
    fn with(
        ranges: Ranges,
        limits: Vec<BTreeSet<&'a Dim>>,
        needs: BTreeSet<Need<'a>>,
        broken: bool,
    ) -> Self {
        let mut named = HashMap::<_, Vec<_>>::new();
        for (at, set) in limits.iter().enumerate() {
            let mut names = vec![];
            set.iter().for_each(|d| symbols(d, &mut names));
            for name in names {
                named.entry(name).or_default().push(at)
            }
        }
        Self {
            ranges,
            limits,
            needs,
            broken,
            named,
        }
    }
    /// Whether it says nothing, so all lengths are allowed.
    pub fn free(&self) -> bool {
        self.ranges.is_empty() && self.limits.is_empty() && self.needs.is_empty() && !self.broken
    }
    /// Whether some lengths that it allows meet all needs up to this kind.
    pub fn possible(&self, kinds: usize, fuel: &mut usize) -> Answer {
        if self.broken {
            return Answer::No;
        }
        let limits = self.limits.iter();
        let limits = limits.map(|set| Sizes::from(0, set.clone())).collect();
        let needs = self.needs.iter().filter(|need| need.kind() <= kinds);
        crate::lengths::meet(&limits, &needs.cloned().collect(), &self.ranges, fuel)
    }
    /// Some lengths that it allows, if there are any.
    fn allowed(&self, fuel: &mut usize) -> Answer<Lengths> {
        if self.broken {
            return Answer::No;
        }
        let limits = self.limits.iter();
        let limits = limits.map(|set| Sizes::from(0, set.clone())).collect();
        fit(&limits, None, &self.ranges, fuel)
    }
    /// The greatest lengths, if they make all of these sizes and the number positive.
    /// Without them, others may.
    fn greatest(&self, dims: &[&Dim], number: Option<&Number>) -> Option<Lengths> {
        let mut names = number.map_or(vec![], Number::symbols);
        dims.iter().for_each(|d| symbols(d, &mut names));
        let length = |name: &str| self.ranges.get(name).map_or(u32::MAX, |range| range.1);
        let lengths = names.into_iter().map(|name| (name.into(), length(name)));
        let lengths = lengths.collect();
        let sizes = dims.iter().map(|&d| Number(vec![(1, vec![d])]));
        for number in sizes.collect::<Vec<_>>().iter().chain(number) {
            number.positive(&lengths).ok()?.filter(|&yes| yes)?;
        }
        Some(lengths)
    }
    /// The limits that have to do with these sizes, also through other limits, or
    /// nothing if there is too little fuel to find them.
    fn around<'d>(
        &'d self,
        mut todo: Vec<&'d str>,
        fuel: &mut usize,
    ) -> Option<Vec<&'d BTreeSet<&'a Dim>>> {
        let (mut names, mut found) = (HashSet::new(), BTreeSet::new());
        while let Some(name) = todo.pop() {
            if !names.insert(name) {
                continue;
            }
            for &at in self.named.get(name).into_iter().flatten() {
                *fuel = fuel.checked_sub(1)?;
                if found.insert(at) {
                    let set = self.limits[at].iter();
                    set.for_each(|d| symbols(d, &mut todo))
                }
            }
        }
        Some(found.into_iter().map(|at| &self.limits[at]).collect())
    }
}
/// Whether some lengths make a number positive.
enum Positive {
    Yes(Lengths),
    /// There are lengths, and none of them does.
    Never,
    /// The facts allow no lengths. Nothing follows from that, and the design has another
    /// mistake.
    NoLengths,
    Unknown,
}
/// The words for the sizes of a graph.
struct Names {
    /// One name for all that are proven to be the same.
    proven: HashMap<Dim, Dim>,
    /// The same if each pair of rows without an answer was equal as well.
    perhaps: Option<HashMap<Dim, Dim>>,
    /// The place of each name of the rows.
    places: HashMap<Dim, usize>,
    /// Each size in no row that has a possible value and no proven name.
    open: HashMap<Dim, Open>,
}
/// The names that a size has no answer for. It may be any of them, and they are not the
/// same as each other for that.
struct Open {
    /// Their places, in order.
    names: Vec<usize>,
    /// No name from this place on was compared, as there was too little fuel.
    rest: usize,
}
impl Names {
    /// Whether the facts make two sizes the same.
    fn same(&self, a: &Dim, b: &Dim) -> Answer {
        let same = |names: &HashMap<Dim, Dim>| {
            let name = |d| names.get(d).unwrap_or(d).clone();
            name(a).equivalent(&name(b))
        };
        if a.equivalent(b) || same(&self.proven) {
            return Answer::Yes(());
        }
        // No lengths make two numbers equal.
        if let (Dim::Lit(_), Dim::Lit(_)) = (a, b) {
            return Answer::No;
        }
        let name = |d| self.proven.get(d).unwrap_or(d);
        let open = |d, other| {
            let Open { names, rest } = self.open.get(d)?;
            let place = self.places.get(name(other))?;
            Some(place >= rest || names.binary_search(place).is_ok())
        };
        // Two sizes that are in no row are not compared with each other.
        let both = [a, b].iter().all(|&d| self.open.contains_key(d));
        if both || open(a, b) == Some(true) || open(b, a) == Some(true) {
            return Answer::Unknown;
        }
        match &self.perhaps {
            Some(names) if same(names) => Answer::Unknown,
            _ => Answer::No,
        }
    }
}
/// Whether some of these lengths give two sizes different values, or only one of them a
/// possible one. A value that is too large for the arithmetic says nothing.
fn apart(samples: &[Lengths], a: &Dim, b: &Dim) -> bool {
    let sizes = samples.iter().map(|s| [a.extent(s), b.extent(s)]);
    let known = |size: &_| !matches!(size, Err(Error::Limit) | Ok(None));
    let mut sizes = sizes.filter(|sizes| sizes.iter().all(known));
    sizes.any(|[a, b]| a != b)
}
/// The lengths that a graph allows, read when a shape needs them. A check of the
/// types goes on row by row, so the range that makes a size zero may come later.
pub(crate) struct Declared<'a> {
    graph: Option<&'a Plain<'a>>,
    domain: OnceCell<Domain<'a>>,
    /// Lengths that the graph allows, from the answers so far. They answer most
    /// questions that come later.
    found: RefCell<Lengths>,
    /// The numbers of elements that are the same. Each is proven once.
    equal: RefCell<HashSet<[Count; 2]>>,
    /// Whether each of these sizes is proven to be another one than zero.
    some: RefCell<HashMap<Dim, bool>>,
    /// The symbols with a finite range (3352): a declared one, or a slot makes the
    /// length the same as a size of such symbols.
    finite: OnceCell<HashSet<&'a str>>,
    /// Choice of fuel, for all shapes of the graph.
    fuel: Cell<usize>,
}
impl<'a> Declared<'a> {
    pub fn new(graph: &'a Plain<'a>) -> Self {
        Self::with(Some(graph), OnceCell::new())
    }
    /// The same for facts that are known.
    fn known(domain: Domain<'a>) -> Self {
        Self::with(None, domain.into())
    }
    fn with(graph: Option<&'a Plain<'a>>, domain: OnceCell<Domain<'a>>) -> Self {
        Self {
            graph,
            domain,
            found: RefCell::default(),
            equal: RefCell::default(),
            some: RefCell::default(),
            finite: OnceCell::new(),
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
            let none = || Domain::of([], &[], Ranges::new());
            self.graph.map_or_else(none, Domain::new)
        })
    }
    /// Lines 3351, 4344. Whether one of these sizes is zero, whatever the lengths
    /// are: it is the number zero, or no lengths that the graph allows make all of
    /// them positive. A graph that allows none has another mistake.
    pub fn zero<'d>(&self, dims: impl IntoIterator<Item = &'d Dim>) -> Answer {
        let mut open = vec![];
        for d in dims {
            match d.extent(&Default::default()) {
                Ok(Some(0)) => return Answer::Yes(()),
                Ok(None) => open.push(d),
                // One that is no possible size has its own refusal.
                Ok(Some(_)) | Err(_) => (),
            }
        }
        if open.is_empty() {
            return Answer::No;
        }
        let positive = |d: &&Dim| matches!(d.extent(&self.found.borrow()), Ok(Some(1..)));
        if open.iter().all(positive) {
            return Answer::No;
        }
        match self.positive(&open, None, usize::MAX) {
            Positive::Yes(lengths) => {
                self.found.borrow_mut().extend(lengths);
                Answer::No
            }
            Positive::Never => Answer::Yes(()),
            Positive::NoLengths => Answer::No,
            Positive::Unknown => Answer::Unknown,
        }
    }
    /// Whether some lengths make these sizes and the number positive. The question takes
    /// at most this much fuel.
    fn positive(&self, dims: &[&Dim], number: Option<&Number>, most: usize) -> Positive {
        let mut fuel = self.fuel.get().min(most);
        let rest = self.fuel.get() - fuel;
        let found = self.positive_with(dims, number, &mut fuel);
        self.fuel.set(rest + fuel);
        found
    }
    fn positive_with(&self, dims: &[&Dim], number: Option<&Number>, fuel: &mut usize) -> Positive {
        let domain = self.domain();
        if domain.broken {
            return Positive::NoLengths;
        }
        let mut names = number.map_or(vec![], Number::symbols);
        dims.iter().for_each(|d| symbols(d, &mut names));
        let Some(limits) = domain.around(names, fuel) else {
            return Positive::Unknown;
        };
        // Without a limit any lengths do. The greatest ones answer most questions.
        if limits.is_empty()
            && let Some(lengths) = domain.greatest(dims, number)
        {
            return Positive::Yes(lengths);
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
        // If all sizes can be positive, one answer is enough for all questions. If not,
        // or if that has no answer, the real question comes next.
        if !limits.is_empty() {
            let mut part = *fuel / 2;
            *fuel -= part;
            let all = ask(1, &mut part);
            *fuel += part;
            if let Answer::Yes(lengths) = all {
                return Positive::Yes(lengths);
            }
        }
        match ask(0, fuel) {
            Answer::Yes(lengths) => Positive::Yes(lengths),
            Answer::No => match fit(&sets(0), None, &domain.ranges, fuel) {
                Answer::Yes(_) => Positive::Never,
                Answer::No => Positive::NoLengths,
                Answer::Unknown => Positive::Unknown,
            },
            Answer::Unknown => Positive::Unknown,
        }
    }
    /// Whether some lengths make the second size greater than the first one.
    fn less(&self, a: &Dim, b: &Dim, most: usize) -> Positive {
        self.positive(&[], Some(&Number(vec![(1, vec![b]), (-1, vec![a])])), most)
    }
    /// Whether all lengths in this size have a finite range (3352). What is known is
    /// kept, and each new symbol is told once to the sizes that name it, so the order
    /// of the questions and of the slots does not count.
    fn finite(&self, d: &Dim) -> bool {
        let domain = self.domain();
        let finite = self.finite.get_or_init(|| {
            // The other symbols of each size in a slot that are not known yet.
            let mut open = vec![];
            let mut readers = HashMap::<_, Vec<_>>::new();
            let mut todo: Vec<_> = vec![];
            for (at, set) in domain.limits.iter().enumerate() {
                for d in set.iter().filter(|_| set.len() > 1) {
                    let mut names = vec![];
                    symbols(d, &mut names);
                    let names: HashSet<_> = names.into_iter().collect();
                    let place = open.len();
                    open.push((at, names.len()));
                    names
                        .iter()
                        .for_each(|&name| readers.entry(name).or_default().push(place));
                    todo.extend(names.into_iter().filter(|&n| domain.ranges.contains_key(n)));
                }
            }
            let mut finite = HashSet::new();
            let mut ready: Vec<_> = open.iter().filter(|x| x.1 == 0).map(|x| x.0).collect();
            loop {
                if let Some(at) = ready.pop() {
                    // One finite size makes the ones that are a length alone finite.
                    let names = domain.limits[at].iter().filter_map(|d| match d {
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
        let known = |name: &&str| domain.ranges.contains_key(*name) || finite.contains(*name);
        names.iter().all(known)
    }
    /// Lines 3351, 3352. Whether the lengths with a finite range alone give this size its
    /// value: no lengths that the graph allows differ only in the others and change it. With
    /// the size without each length that it does not depend on.
    fn bounded(&self, d: &Dim) -> (Answer, Dim) {
        let mut d = d.clone();
        if self.finite(&d) {
            return (Answer::Yes(()), d);
        }
        let domain = self.domain();
        // All sizes of a slot are the same, so another one of them may say it.
        let sets = domain.limits.iter().filter(|set| set.contains(&d));
        let same = sets.flatten().find(|other| self.finite(other));
        if let Some(&other) = same {
            return (Answer::Yes(()), other.clone());
        }
        let open = |d: &Dim| -> BTreeSet<String> {
            let mut names = vec![];
            symbols(d, &mut names);
            let open = |name: &&str| !self.finite(&Dim::Var((*name).into()));
            names.into_iter().filter(open).map(String::from).collect()
        };
        for name in open(&d) {
            let mut fuel = self.fuel.get();
            // Choice. The question that decides comes after this one.
            let mut part = fuel / 4;
            fuel -= part;
            if depends(&d, &domain.ranges, &name, &mut part) == Answer::No {
                // Independence compares only legal extents. Zero must give one too.
                let mut at_zero = d.clone();
                at_zero.specialize(&[(name, 0)].into());
                if always(&at_zero, &domain.ranges) {
                    d = at_zero.normal()
                }
            }
            self.fuel.set(fuel + part)
        }
        if self.finite(&d) {
            return (Answer::Yes(()), d);
        }
        // The same facts once more, with other names for these lengths.
        let mut fuel = self.fuel.get();
        let mut names = vec![];
        symbols(&d, &mut names);
        let limits = domain.around(names, &mut fuel);
        self.fuel.set(fuel);
        let Some(limits) = limits else {
            return (Answer::Unknown, d);
        };
        // Both copies rename every symbol. Only finite lengths are shared.
        let mut twice = Vec::<BTreeSet<_>>::new();
        let [one, twin] = [0, 1].map(|side| {
            let word = |name: &str| {
                let shared = self.finite(&Dim::Var(name.into()));
                format!("{}:{name}", if shared { 2 } else { side })
            };
            for set in &limits {
                twice.push(set.iter().map(|d| d.renamed(&word)).collect());
            }
            d.renamed(&word)
        });
        let limits = twice.iter().map(|set| set.iter().collect());
        let ranges = domain
            .ranges
            .iter()
            .map(|(name, &r)| (format!("2:{name}"), r))
            .collect();
        let facts = Domain::with(ranges, limits.collect(), BTreeSet::new(), domain.broken);
        let facts = Declared::known(facts);
        facts.fuel.set(self.fuel.get());
        // Both have the same facts, so one of the two gaps is enough.
        let known = match facts.less(&one, &twin, usize::MAX) {
            Positive::Never => Answer::Yes(()),
            Positive::Yes(_) | Positive::NoLengths => Answer::No,
            Positive::Unknown => Answer::Unknown,
        };
        self.fuel.set(facts.fuel.get());
        (known, d)
    }
    /// Line 3409. Whether this size is proven to be another one than zero for all lengths that
    /// the graph allows. If it allows none, nothing is proven.
    pub fn never_zero(&self, d: &Dim) -> bool {
        if let Some(&known) = self.some.borrow().get(d) {
            return known;
        }
        let normal = d.normal();
        if let Ok(Some(n)) = normal.extent(&Default::default()) {
            return n > 0;
        }
        let empty = Number(vec![(1, vec![]), (-1, vec![&normal])]);
        let never = self.positive(&[], Some(&empty), usize::MAX);
        let known = matches!(never, Positive::Never);
        self.some.borrow_mut().insert(d.clone(), known);
        known
    }
    /// Whether some lengths make a gap positive, or the same one with the other sign. An
    /// example for one of them is often easy where the other one has no answer, so both
    /// first get a part of the fuel, and then all that is left.
    fn apart(gap: impl Fn(i128, usize) -> Positive) -> Positive {
        for most in [Self::PART, usize::MAX] {
            let mut open = false;
            for sign in [1, -1] {
                match gap(sign, most) {
                    Positive::Never => (),
                    Positive::Unknown => open = true,
                    found => return found,
                }
            }
            if !open {
                return Positive::Never;
            }
        }
        Positive::Unknown
    }
    /// Lines 3351, 3382. Whether two numbers of elements, each a number and the sizes
    /// to multiply it with, are the same for all lengths that the graph allows. Only
    /// lengths with a finite range are multiplied with each other, so there is no such
    /// question for others (3352, 3353).
    pub fn same(&self, (n, a): (i128, &[Dim]), (m, b): (i128, &[Dim])) -> Option<Answer> {
        let question = [(n, a.to_vec()), (m, b.to_vec())];
        if self.equal.borrow().contains(&question) {
            return Some(Answer::Yes(()));
        }
        let own = |dims: &[Dim]| match dims {
            // Nothing is multiplied with it.
            [_] => (Answer::Yes(()), dims.to_vec()),
            _ => {
                let all = dims.iter().map(|d| self.bounded(d));
                let (known, dims): (Vec<_>, _) = all.unzip();
                (Answer::all(known), dims)
            }
        };
        let ((known, a), (other, b)) = (own(a), own(b));
        match Answer::all([known, other]) {
            Answer::Yes(()) => (),
            Answer::No => return None,
            Answer::Unknown => return Some(Answer::Unknown),
        }
        let gap = |sign: i128, most| {
            let (n, m) = (sign * n, -sign * m);
            let gap = Number(vec![(n, a.iter().collect()), (m, b.iter().collect())]);
            self.positive(&[], Some(&gap), most)
        };
        let same = match Self::apart(gap) {
            Positive::Never => Answer::Yes(()),
            Positive::Yes(_) | Positive::NoLengths => Answer::No,
            Positive::Unknown => Answer::Unknown,
        };
        match same {
            Answer::Yes(()) => drop(self.equal.borrow_mut().insert(question)),
            Answer::No | Answer::Unknown => (),
        }
        Some(same)
    }
    /// One name for all of these sizes that are the same, a number if they are one.
    /// The sizes of one slot are. Of the others, only those need a proof that have
    /// the same value for the lengths in `samples`. The other sizes are in no row.
    fn names(&self, dims: BTreeSet<&Dim>, others: &[Dim]) -> Names {
        let domain = self.domain();
        let mut fuel = self.fuel.get();
        let found = domain.allowed(&mut fuel);
        self.fuel.set(fuel);
        // Without any lengths, nothing about a size follows.
        if found == Answer::No {
            return Names {
                proven: HashMap::new(),
                perhaps: None,
                places: HashMap::new(),
                open: HashMap::new(),
            };
        }
        let others: BTreeSet<_> = others.iter().filter(|d| !dims.contains(d)).collect();
        let others: Vec<_> = others.into_iter().collect();
        // The first one of a group gives the name. The order is always the same.
        let mut dims: Vec<_> = dims.into_iter().collect();
        dims.sort_by_key(|d| match d {
            Dim::Lit(_) => 0,
            Dim::Var(name) if domain.ranges.contains_key(name) => 1,
            Dim::Var(_) => 2,
            // The simple one is the easier one in each question.
            d => 2 + d.depth(),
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
        let (mut places, mut others_open) = (HashMap::new(), HashMap::new());
        let (proven, open) = match found {
            Answer::Yes(lengths) => {
                let (mut proven, open, mut samples) = self.proved(&ones, &others, lengths);
                for d in &ones {
                    let (name, place) = (proven.get(d).unwrap_or(d), places.len());
                    places.entry(name.clone()).or_insert(place);
                }
                for (d, found) in self.compared(&others, &places, &mut samples) {
                    match found {
                        Ok(name) => drop(proven.insert(d, name.clone())),
                        Err(open) => drop(others_open.insert(d.clone(), open)),
                    }
                }
                (proven, open)
            }
            // No lengths tell any two sizes apart.
            _ => {
                let any = Dim::Lit(1);
                let ones = ones.into_iter().chain(others.iter().copied());
                let open = ones.map(|d| (d, any.clone())).collect();
                (HashMap::new(), open)
            }
        };
        let mut words = |perhaps: bool| {
            let mut names = HashMap::new();
            for (i, &d) in dims.iter().enumerate() {
                let one = one[&first(&mut group, i)];
                let name = proven.get(one).unwrap_or(one);
                let open = open.get(one).filter(|_| perhaps);
                let name = open.unwrap_or(name);
                if (perhaps || !matches!(d, Dim::Lit(_))) && d != name {
                    names.insert(d.clone(), name.clone());
                }
            }
            for &d in &others {
                let name = proven.get(d);
                let open = open.get(name.unwrap_or(d)).filter(|_| perhaps);
                if let Some(name) = open.or(name) {
                    names.insert(d.clone(), name.clone());
                }
            }
            names
        };
        Names {
            proven: words(false),
            perhaps: (!open.is_empty()).then(|| words(true)),
            places,
            open: others_open,
        }
    }
    /// The same for sizes that no slot has together, with a proof for each. The second
    /// names are for those that have no answer. With the lengths that tell them apart, and
    /// a length for each symbol in the others.
    fn proved<'d>(
        &self,
        dims: &[&'d Dim],
        others: &[&'d Dim],
        lengths: Lengths,
    ) -> (HashMap<&'d Dim, Dim>, HashMap<&'d Dim, Dim>, Vec<Lengths>) {
        let (mut names, mut open) = (HashMap::new(), HashMap::new());
        // No limit has to do with the other lengths, so they are free.
        let mut free = vec![];
        dims.iter()
            .chain(others)
            .for_each(|d| symbols(d, &mut free));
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
        // A question first gets a part of the fuel, and at the end all that is left. So
        // one that needs much of it does not take it from the others.
        let mut groups = vec![(dims.to_vec(), 0, Self::PART)];
        let mut late = vec![];
        let split = |group: Vec<&'d Dim>, sample: &Lengths| {
            let mut parts = BTreeMap::<_, Vec<_>>::new();
            for d in group {
                let size = d.extent(sample).ok().flatten();
                parts.entry(size).or_default().push(d)
            }
            parts.into_values()
        };
        while let Some((group, at, part)) = groups.pop().or_else(|| late.pop()) {
            if let Some(sample) = samples.get(at) {
                // Without fuel for this the sizes are not told apart.
                if self.spend(group.len()).is_none() {
                    open.extend(group.iter().map(|&d| (d, group[0].clone())));
                    continue;
                }
                groups.extend(split(group, sample).map(|group| (group, at + 1, part)));
                continue;
            }
            let size = |sample| group[0].extent(sample).ok().flatten();
            let number = size(&samples[0]).and_then(|n| u32::try_from(n).ok());
            let number = number
                .filter(|&n| samples.iter().all(|s| size(s) == Some(n.into())))
                .map(Dim::Lit);
            // Only a proof makes the number the name. Without one, the first size is it.
            let never = |a: &Dim, b: &Dim| matches!(self.less(a, b, part), Positive::Never);
            let number = number.filter(|n| never(n, group[0]) && never(group[0], n));
            let name = number.unwrap_or_else(|| group[0].clone());
            let (mut found, mut left) = (None, vec![]);
            for &d in &group {
                if *d == name || names.contains_key(d) {
                    continue;
                }
                let mut unknown = false;
                for (a, b) in [(&name, d), (d, &name)] {
                    match self.less(a, b, part) {
                        Positive::Never => (),
                        Positive::Yes(lengths) => {
                            found = Some(lengths);
                            break;
                        }
                        // The facts allow some lengths, so the last answer had no fuel.
                        Positive::NoLengths | Positive::Unknown => unknown = true,
                    }
                }
                if found.is_some() {
                    break;
                }
                if unknown {
                    left.push(d)
                } else {
                    names.insert(d, name.clone());
                }
            }
            if let Some(lengths) = found {
                // The limit is also one for what is kept. Without fuel for that, these
                // lengths still tell the sizes apart, and each part stays open.
                if self.spend(samples[0].len()).is_none() {
                    let sample = &mut samples[0];
                    let put = |(name, n): (String, _)| (name.clone(), sample.insert(name, n));
                    let old: Vec<_> = lengths.into_iter().map(put).collect();
                    for part in split(group, sample) {
                        open.extend(part.iter().map(|&d| (d, part[0].clone())))
                    }
                    sample.extend(old.into_iter().filter_map(|(name, n)| Some((name, n?))));
                    continue;
                }
                let mut sample = samples[0].clone();
                sample.extend(lengths);
                samples.push(sample);
                groups.push((group, at, part));
                continue;
            }
            if name != *group[0] {
                names.insert(group[0], name.clone());
            }
            if left.is_empty() {
                continue;
            }
            left.insert(0, group[0]);
            if part < usize::MAX {
                late.push((left, at, usize::MAX));
                continue;
            }
            open.extend(left.into_iter().map(|d| (d, name.clone())))
        }
        // A first size may have got its number later.
        let numbers = names.clone();
        for name in names.values_mut().chain(open.values_mut()) {
            if let Some(number) = numbers.get(name) {
                *name = number.clone()
            }
        }
        (names, open, samples)
    }
    /// The names of the rows that these other sizes have, or have no answer for. A size that
    /// has no possible value for some lengths is left out: it is none of them. A size in a
    /// row has one for all lengths that the facts allow, and two sizes are compared where
    /// both have one. No size here gives a name to a row, so nothing rests on it.
    fn compared<'d, 'n>(
        &self,
        others: &[&'d Dim],
        places: &'n HashMap<Dim, usize>,
        samples: &mut Vec<Lengths>,
    ) -> Vec<(&'d Dim, Result<&'n Dim, Open>)> {
        let mut ones: Vec<_> = places.iter().map(|(name, &place)| (place, name)).collect();
        ones.sort_unstable_by_key(|one| one.0);
        // Choice. As much as for the rows.
        let mut fuel = 1 << 22;
        let mut all = vec![];
        // First what the samples say about each pair, which needs little. A name that is
        // open has taken fuel. All names after the last fuel are one number, so what is kept
        // has the same limit as the work.
        for &d in others {
            let possible = self.always_possible(d, &mut fuel);
            if possible == Answer::No {
                continue;
            }
            let (mut names, mut rest) = (vec![], ones.len());
            for &(place, name) in &ones {
                if self.spend(samples.len() - 1).is_none() {
                    rest = place;
                    break;
                }
                if !apart(samples, d, name) {
                    names.push(place)
                }
            }
            all.push((d, possible, names, rest, None));
        }
        let known = samples.len();
        // Then the proofs, each with a part of the fuel, and at the end with all that is left.
        for part in [Self::PART, usize::MAX] {
            for (d, possible, names, _, found) in &mut all {
                let mut left = vec![];
                for place in std::mem::take(names) {
                    let name = ones[place].1;
                    let more = &samples[known..];
                    if found.is_some() {
                        continue;
                    }
                    // Without fuel it stays open.
                    if self.spend(Self::ASK + more.len()).is_none() {
                        left.push(place);
                        continue;
                    }
                    if apart(more, d, name) {
                        continue;
                    }
                    let mut same = Answer::Yes(());
                    for (a, b) in [(&**d, name), (name, &**d)] {
                        match self.less(a, b, part) {
                            Positive::Never => (),
                            Positive::Yes(lengths) => {
                                same = Answer::No;
                                // It may tell others apart as well.
                                if self.spend(samples[0].len()).is_some() {
                                    let mut sample = samples[0].clone();
                                    sample.extend(lengths);
                                    samples.push(sample)
                                }
                                break;
                            }
                            Positive::NoLengths | Positive::Unknown => same = Answer::Unknown,
                        }
                    }
                    match Answer::all([same, *possible]) {
                        Answer::Yes(()) => *found = Some(name),
                        Answer::No => (),
                        Answer::Unknown => left.push(place),
                    }
                }
                *names = left
            }
        }
        let all = all.into_iter();
        all.map(|(d, _, names, rest, found)| (d, found.ok_or(Open { names, rest })))
            .collect()
    }
    /// Choice. The fuel that each question about a pair of sizes gets first.
    const PART: usize = 1 << 19;
    /// Choice. The fuel for a question itself, also if it has no answer at once.
    const ASK: usize = 1 << 6;
    /// Whether this size, which is in no row and so limits nothing, has a possible value
    /// (4345) for all lengths that the graph allows.
    fn always_possible(&self, d: &Dim, fuel: &mut usize) -> Answer {
        let domain = self.domain();
        if always(d, &domain.ranges) || domain.broken {
            return Answer::Yes(());
        }
        // How many times the size after the greatest one goes into it: zero for all
        // possible values, and at least one, or minus one, for the others.
        const HALF: NonZeroU64 = NonZeroU64::new(1 << 32).unwrap();
        let whole = |d: Dim| Dim::FloorDiv(Box::new(d), HALF);
        let above = whole(whole(d.clone()));
        let below = Dim::Scale(-1, Box::new(above.clone()));
        let mut names = vec![];
        symbols(d, &mut names);
        let Some(limits) = domain.around(names, fuel) else {
            return Answer::Unknown;
        };
        let limits = limits.into_iter().map(|set| Sizes::from(0, set.clone()));
        let limits: BTreeSet<_> = limits.collect();
        Answer::all([&above, &below].map(|d| {
            let mut sets = limits.clone();
            sets.insert(Sizes::from(1, [d].into()));
            match fit(&sets, None, &domain.ranges, fuel) {
                Answer::Yes(_) => Answer::No,
                Answer::No => Answer::Yes(()),
                Answer::Unknown => Answer::Unknown,
            }
        }))
    }
    /// Whether some lengths that the graph allows make an array one without elements.
    fn may_be_empty(&self, dims: &[Dim]) -> Answer {
        let domain = self.domain();
        if domain.broken {
            return Answer::No;
        }
        Answer::any(dims.iter().map(|d| {
            let d = &d.normal();
            let mut names = vec![];
            symbols(d, &mut names);
            let mut fuel = self.fuel.get();
            let found = match domain.around(names, &mut fuel) {
                Some(limits) => {
                    let sets = limits.into_iter().map(|set| Sizes::from(0, set.clone()));
                    let (least, most, dims) = (0, 0, [d].into());
                    let sets = sets.chain([Sizes { least, most, dims }]).collect();
                    match fit(&sets, None, &domain.ranges, &mut fuel) {
                        Answer::Yes(_) => Answer::Yes(()),
                        Answer::No => Answer::No,
                        Answer::Unknown => Answer::Unknown,
                    }
                }
                None => Answer::Unknown,
            };
            self.fuel.set(fuel);
            found
        }))
    }
}
/// Whether each length within the ranges makes the size a possible one.
fn always(d: &Dim, ranges: &Ranges) -> bool {
    crate::lengths::span(d, ranges).is_ok_and(|(min, max)| min >= 0 && max <= u64::MAX.into())
}
/// The lengths that at least one of two designs declares for this name, and those between
/// them. Nothing if one of them declares none.
fn either([a, b]: [&Ranges; 2], name: &str) -> Option<(u32, u32)> {
    let (a, b) = (a.get(name)?, b.get(name)?);
    Some((a.0.min(b.0), a.1.max(b.1)))
}
/// The lengths that both of two designs declare for this name.
fn common([a, b]: [&Ranges; 2], name: &str) -> Option<(u32, u32)> {
    match (a.get(name), b.get(name)) {
        (Some(a), Some(b)) => Some((a.0.max(b.0), a.1.min(b.1))),
        (one, other) => one.or(other).copied(),
    }
}
/// Lines 3351, 3382. Whether two sizes are equal for all lengths, each within the ranges of
/// its own design. The lengths with these names are the same in both, and may be those of
/// either design. All others are not the same. No answer at all without such lengths.
fn alike(sides: [(&Dim, &Ranges); 2], shared: &BTreeSet<&str>, fuel: &mut usize) -> Option<Answer> {
    let (mut ranges, mut sizes) = (Ranges::new(), vec![]);
    for (i, (d, own)) in sides.into_iter().enumerate() {
        let word = |name: &str| format!("{}:{name}", if shared.contains(name) { 2 } else { i });
        let d = d.normal();
        let mut names = vec![];
        symbols(&d, &mut names);
        for name in names {
            let range = if shared.contains(name) {
                either(sides.map(|side| side.1), name)
            } else {
                own.get(name).copied()
            };
            if let Some(range) = range {
                ranges.insert(word(name), range);
            }
        }
        sizes.push(d.renamed(&word))
    }
    if ranges.values().any(|(min, max)| min > max) {
        return None;
    }
    let limits = sizes.iter().filter(|d| !always(d, &ranges));
    let limits = limits.map(|d| [d].into()).collect();
    let facts = Declared::known(Domain::with(ranges, limits, BTreeSet::new(), false));
    // Choice. So a question without an answer leaves fuel for some others.
    let part = *fuel / 4;
    facts.fuel.set(part);
    let same = match Declared::apart(|sign, most| match sign {
        1 => facts.less(&sizes[0], &sizes[1], most),
        _ => facts.less(&sizes[1], &sizes[0], most),
    }) {
        Positive::Never => Some(Answer::Yes(())),
        Positive::Yes(_) => Some(Answer::No),
        Positive::NoLengths => None,
        Positive::Unknown => Some(Answer::Unknown),
    };
    *fuel = *fuel - part + facts.fuel.get();
    same
}
/// Whether the size depends on this length: some lengths within the ranges differ in it
/// alone and change the size.
fn depends(d: &Dim, ranges: &Ranges, name: &str, fuel: &mut usize) -> Answer {
    let mut others = vec![];
    symbols(d, &mut others);
    let others = others.into_iter().filter(|&n| n != name).collect();
    match alike([(d, ranges); 2], &others, fuel) {
        Some(Answer::No) => Answer::Yes(()),
        Some(Answer::Yes(())) | None => Answer::No,
        Some(Answer::Unknown) => Answer::Unknown,
    }
}
/// What a design has in common with the first one of a comparison (3351, 3382). Only a
/// row or a port that both have proves it.
#[derive(Clone, Default)]
pub(crate) struct Links {
    /// What is proven. Only this joins the designs.
    proven: Shared,
    /// What has no answer within the limit of work.
    open: Shared,
    /// The declared ranges of the two designs. A length has no other one in any proof.
    ranges: [Ranges; 2],
    /// Whether there are more pairs of ports without an answer than those in `open`.
    rest: bool,
    /// The ports so far.
    seen: HashSet<[Dim; 2]>,
    /// Choice of fuel, for all proofs.
    fuel: usize,
}
#[derive(Clone, Default)]
struct Shared {
    /// The names that are the ones of the first design.
    names: HashSet<String>,
    /// Equal sizes, each as the first design and as this one writes it.
    sizes: BTreeSet<[Dim; 2]>,
}
impl Links {
    pub fn new(first: &AirBuilder, own: &AirBuilder) -> Self {
        Self {
            ranges: [first, own].map(AirBuilder::declared),
            fuel: 1 << 23,
            ..Self::default()
        }
    }
    fn open(&self) -> bool {
        self.rest || !self.open.names.is_empty() || !self.open.sizes.is_empty()
    }
    /// What is proven, and with it all that has no answer.
    fn shared(&self, open: bool) -> impl Iterator<Item = &Shared> {
        [&self.proven].into_iter().chain(open.then_some(&self.open))
    }
    /// A size in a row that both designs have, so it is equal. A name in it is the same
    /// in both if the size depends on it within the ranges of one of them. One that
    /// cancels out, or that changes nothing there, says nothing.
    pub fn row(&mut self, d: &Dim) {
        let d = &d.normal();
        if let Dim::Var(name) = d {
            self.proven.names.insert(name.clone());
            return;
        }
        let mut names = vec![];
        symbols(d, &mut names);
        let mut all = true;
        for name in BTreeSet::from_iter(names) {
            let ranges = self.ranges.iter();
            match Answer::any(ranges.map(|ranges| depends(d, ranges, name, &mut self.fuel))) {
                Answer::Yes(()) => drop(self.proven.names.insert(name.into())),
                Answer::No => all = false,
                Answer::Unknown => {
                    self.open.names.insert(name.into());
                    all = false
                }
            }
        }
        if !all {
            self.proven.sizes.insert([d.clone(), d.clone()]);
        }
    }
    /// One port of both designs. Where both write the same size, this size is equal, and
    /// no more than that: a sum does not say that its parts are the same.
    pub fn port(&mut self, first: &Type, own: &Type) {
        if first.compatible_by(own, &|_, _| Answer::Yes(())) != Answer::Yes(()) {
            return;
        }
        let [mut a, mut b] = [vec![], vec![]];
        first.dims(&mut a);
        own.dims(&mut b);
        for (a, b) in a.into_iter().zip(b) {
            let (a, b) = (&a.normal(), &b.normal());
            match (a, b) {
                (Dim::Lit(_), Dim::Lit(_)) => continue,
                (Dim::Var(a), Dim::Var(b)) if a == b => {
                    self.proven.names.insert(a.clone());
                    continue;
                }
                _ => (),
            }
            let pair = [a.clone(), b.clone()];
            if self.seen.contains(&pair) {
                continue;
            }
            // The limit is also one for what is kept, so each question has a price. Without
            // fuel for it, only the same words on both sides are equal.
            if a == b {
                self.proven.sizes.insert(pair);
                continue;
            }
            let Some(fuel) = self.fuel.checked_sub(Declared::ASK) else {
                self.rest = true;
                continue;
            };
            self.fuel = fuel;
            match self.written_the_same(a, b) {
                Answer::Yes(()) => drop(self.proven.sizes.insert(pair.clone())),
                Answer::No => (),
                Answer::Unknown => drop(self.open.sizes.insert(pair.clone())),
            }
            self.seen.insert(pair);
        }
    }
    /// Whether two designs write one size here: it is equal for all lengths, if those that
    /// both sides depend on are the same. A length that a design fixes may stand for its
    /// number there. A name on which one side does not depend says nothing, however it is
    /// written, and has the range of its own design.
    fn written_the_same(&mut self, a: &Dim, b: &Dim) -> Answer {
        if a.equivalent(b) {
            return Answer::Yes(());
        }
        let [mut names, mut others] = [vec![], vec![]];
        symbols(a, &mut names);
        symbols(b, &mut others);
        let both: BTreeSet<_> = names.into_iter().filter(|n| others.contains(n)).collect();
        // A name that is the same may have the lengths of either design.
        let wide = |names: &BTreeSet<&str>| self.with(names, either);
        let fuel = &mut Cell::new(self.fuel);
        let ask = |[first, own]: &[Ranges; 2], shared: &_| {
            let mut left = fuel.get();
            let same = alike([(a, first), (b, own)], shared, &mut left);
            fuel.set(left);
            same
        };
        // The names that both sides depend on, or nothing if some name has no answer.
        let depend = |[first, own]: &[Ranges; 2], names: &BTreeSet<_>| {
            let mut proven = BTreeSet::new();
            for &name in names {
                let mut left = fuel.get();
                let sides = [(a, first), (b, own)].into_iter();
                let sides = sides.map(|(d, ranges)| depends(d, ranges, name, &mut left));
                let found = Answer::all(sides);
                fuel.set(left);
                match found {
                    Answer::Yes(()) => drop(proven.insert(name)),
                    Answer::No => (),
                    Answer::Unknown => return None,
                }
            }
            Some(proven)
        };
        // Without a name that says nothing, some other one may say nothing as well.
        let mut shared = Some(both.clone());
        while let Some(names) = shared.take() {
            shared = depend(&wide(&names), &names);
            if shared.as_ref() == Some(&names) {
                break;
            }
        }
        // The same with the lengths of each design alone.
        let alone = depend(&self.ranges, &both);
        let other = (alone != shared).then_some(alone);
        let ways = [Some(shared), other].into_iter().flatten();
        let ways = ways.map(|shared| match shared {
            // Without any lengths, this way proves nothing.
            Some(shared) => ask(&self.ranges, &shared).unwrap_or(Answer::No),
            // Line 3354. Only what holds for each choice of the names is an answer: equal
            // for all lengths if none is the same, or different where all of them are.
            None if ask(&wide(&both), &BTreeSet::new()) == Some(Answer::Yes(())) => Answer::Yes(()),
            None if ask(&self.with(&both, common), &both) == Some(Answer::No) => Answer::No,
            None => Answer::Unknown,
        });
        let any = Answer::any(ways);
        self.fuel = fuel.get();
        any
    }
    /// The ranges of the two designs, with this one for these names in both.
    fn with(&self, names: &BTreeSet<&str>, range: Choose) -> [Ranges; 2] {
        let [first, own] = &self.ranges;
        let mut all = self.ranges.clone();
        for &name in names {
            let range = range([first, own], name);
            for ranges in &mut all {
                match range {
                    Some(range) => drop(ranges.insert(name.into(), range)),
                    None => drop(ranges.remove(name)),
                }
            }
        }
        all
    }
}
/// Lines 3351, 3382, 3471. Several designs, to compare the types in one with those in
/// another one. Each has its own lengths, but for its links to the first one. All of
/// their facts hold together, and two sizes are the same if they are for all lengths
/// that these facts allow.
pub(crate) struct Between<'a> {
    parts: Vec<Part<'a>>,
    /// The words for all sizes, without and with the links that have no answer.
    names: [OnceCell<Answer<Names>>; 2],
}
pub(crate) struct Part<'a> {
    pub graph: &'a AirBuilder,
    pub beside: Option<&'a Beside<'a>>,
    pub links: Links,
}
/// The types of the signals and contexts of one design, which are in no row. They say
/// nothing about its lengths.
pub(crate) struct Beside<'a> {
    graph: &'a AirBuilder,
    types: Vec<&'a Type>,
    right: OnceCell<Answer>,
}
impl<'a> Beside<'a> {
    pub fn new(graph: &'a AirBuilder, types: Vec<&'a Type>) -> Self {
        let right = OnceCell::new();
        Self {
            graph,
            types,
            right,
        }
    }
    /// Lines 3351, 3382. Whether these types are right as they are written, all together.
    /// The design is checked with one more row that has them, so the rules are the ones
    /// for the type of any row. This comes before any size is compared, which would hide
    /// a term that changes nothing.
    fn right(&self) -> Answer {
        *self.right.get_or_init(|| {
            if self.types.is_empty() {
                return Answer::Yes(());
            }
            let mut design = self.graph.clone();
            let types: Vec<_> = self.types.iter().map(|&t| t.clone()).collect();
            design.region(&types, &[]);
            let checked = design.resolved_types().map(drop);
            let checked = checked.and_then(|()| design.check_slots());
            let checked = match checked.and_then(|()| design.check_lengths()) {
                Ok(()) => Answer::Yes(()),
                Err(Error::Limit) => Answer::Unknown,
                Err(_) => Answer::No,
            };
            Answer::all([checked, Answer::plain(self.graph.allows(&design))])
        })
    }
}
/// The designs, each with its own names, and the sizes that are equal in two of them.
struct Joined {
    graphs: Vec<AirBuilder>,
    links: Vec<[Dim; 2]>,
    /// The one that each design declares. A name that two of them share has both.
    ranges: Ranges,
}
impl Joined {
    fn domain(&self) -> Domain<'_> {
        let conditions = self.graphs.iter().map(AirBuilder::conditions);
        Domain::of(conditions, &self.links, self.ranges.clone())
    }
}
impl<'a> Between<'a> {
    pub fn new(parts: Vec<Part<'a>>) -> Self {
        Self {
            parts,
            names: Default::default(),
        }
    }
    /// Whether some link has no answer.
    fn open(&self) -> bool {
        self.parts.iter().any(|part| part.links.open())
    }
    /// This size with the names of its part. No two parts have such a name together,
    /// but for those that a link has.
    fn name(&self, part: usize, d: &Dim, open: bool) -> Dim {
        d.renamed(&|name| self.word(part, name, open))
    }
    fn word(&self, part: usize, name: &str, open: bool) -> String {
        let mut shared = self.parts[part].links.shared(open);
        let linked = shared.any(|shared| shared.names.contains(name));
        format!("{}:{name}", if linked { 0 } else { part })
    }
    fn joined(&self, open: bool) -> Result<Joined, Error> {
        let (mut graphs, mut links, mut ranges) = (vec![], vec![], Ranges::new());
        for (i, part) in self.parts.iter().enumerate() {
            let own = |d: &mut Dim| *d = self.name(i, d, open);
            graphs.push(part.graph.with_sizes(&own, None)?);
            for (name, (min, max)) in part.graph.declared() {
                let name = self.word(i, &name, open);
                meet(&mut ranges, &BoundedDim { name, min, max });
            }
            let sizes = part.links.shared(open).flat_map(|shared| &shared.sizes);
            links.extend(sizes.map(|[a, b]| [self.name(0, a, open), self.name(i, b, open)]))
        }
        Ok(Joined {
            graphs,
            links,
            ranges,
        })
    }
    /// Whether some lengths meet all conditions of all these designs, so that one run
    /// may have them.
    pub fn possible(&self) -> Answer {
        // Each design has passed with this much alone.
        let mut fuel = self.parts.len() << 22;
        match self.possible_with(false, &mut fuel) {
            // A link without an answer could take these lengths away.
            Answer::Yes(()) if self.parts.iter().any(|part| part.links.rest) => Answer::Unknown,
            Answer::Yes(()) if self.open() => match self.possible_with(true, &mut fuel) {
                Answer::Yes(()) => Answer::Yes(()),
                Answer::No | Answer::Unknown => Answer::Unknown,
            },
            possible => possible,
        }
    }
    fn possible_with(&self, open: bool, fuel: &mut usize) -> Answer {
        let mut ask = |parts: &Self, part: usize| {
            let Ok(joined) = parts.joined(open) else {
                return Answer::Unknown;
            };
            let mut part = *fuel / part;
            *fuel -= part;
            let found = joined.domain().possible(Need::ALL, &mut part);
            *fuel += part;
            found
        };
        // Lengths with the same names in an equal size are the easier question. Only
        // their absence says nothing.
        let sizes = |links: &Links| links.shared(open).any(|shared| !shared.sizes.is_empty());
        if self.parts.iter().any(|part| sizes(&part.links)) {
            let parts = self.parts.iter().map(|part| {
                let mut links = part.links.clone();
                let mut names = vec![];
                let sizes = part.links.shared(open).flat_map(|shared| &shared.sizes);
                sizes.flatten().for_each(|d| symbols(d, &mut names));
                links
                    .proven
                    .names
                    .extend(names.into_iter().map(String::from));
                Part {
                    graph: part.graph,
                    beside: None,
                    links,
                }
            });
            match ask(&Between::new(parts.collect()), 2) {
                Answer::Yes(()) => return Answer::Yes(()),
                Answer::No | Answer::Unknown => (),
            }
        }
        ask(self, 1)
    }
    /// Whether a type that this part declares is right and is the same as one of its rows.
    pub fn declares(&self, part: usize, ty: &Type, port: &Type) -> Answer {
        let right = self.parts[part].beside.map_or(Answer::No, Beside::right);
        match right {
            Answer::No => Answer::No,
            Answer::Yes(()) => self.same([part, part], ty, port),
            Answer::Unknown => Answer::all([Answer::Unknown, self.same([part, part], ty, port)]),
        }
    }
    /// Whether a type of one part is the same as a type of another one. Both are checked
    /// before: the rows with their design, and the other types by `declares`.
    pub fn same(&self, [i, j]: [usize; 2], a: &Type, b: &Type) -> Answer {
        a.compatible_by(b, &|a, b| {
            // A link says it, also if the designs together allow no lengths. That has its
            // own refusal.
            let links = &self.parts[j].links.proven.sizes;
            if i == 0 && !links.is_empty() && links.contains(&[a.normal(), b.normal()]) {
                return Answer::Yes(());
            }
            let ask = |open| {
                let (a, b) = (self.name(i, a, open), self.name(j, b, open));
                if a.equivalent(&b) {
                    return Answer::Yes(());
                }
                match self.names(open) {
                    Answer::Yes(names) => names.same(&a, &b),
                    Answer::No | Answer::Unknown => Answer::Unknown,
                }
            };
            match ask(false) {
                Answer::No if self.parts.iter().any(|part| part.links.rest) => Answer::Unknown,
                // A link without an answer could make them equal.
                Answer::No if self.open() => match ask(true) {
                    Answer::No => Answer::No,
                    Answer::Yes(()) | Answer::Unknown => Answer::Unknown,
                },
                same => same,
            }
        })
    }
    fn names(&self, open: bool) -> &Answer<Names> {
        self.names[usize::from(open)].get_or_init(|| {
            let Ok(joined) = self.joined(open) else {
                return Answer::Unknown;
            };
            let mut dims: BTreeSet<_> = joined.graphs.iter().flat_map(AirBuilder::dims).collect();
            let mut more = vec![];
            for (i, part) in self.parts.iter().enumerate() {
                // Wrong ones are the same as no other type.
                if let Some(beside) = part.beside.filter(|b| b.right() != Answer::No) {
                    let mut sizes = vec![];
                    beside.types.iter().for_each(|t| t.dims(&mut sizes));
                    more.extend(sizes.into_iter().map(|d| self.name(i, d, open)))
                }
            }
            dims.extend(joined.links.iter().flatten());
            Answer::Yes(Declared::known(joined.domain()).names(dims, &more))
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
                                None => {
                                    declared.may_be_empty(dims).or(Error::Limit)?;
                                    empty = true
                                }
                            }
                        }
                    }
                    let bytes = usize::from(selected.bits()).div_ceil(8);
                    if !empty && volume.checked_mul(bytes).is_none() {
                        declared.may_be_empty(dims).or(Error::Limit)?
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
    /// Line 3354. A check of the sizes in their normal form. It has other numbers than the
    /// written one, so it may be the one that passes the limit of the arithmetic or of the
    /// work. What the check proves for the sizes as they are written is as good then.
    pub(crate) fn either<T>(&self, check: impl Fn(&Plain) -> Result<T, Error>) -> Result<T, Error> {
        let plain = Plain::new(self);
        match check(&plain) {
            Err(Error::Limit) if plain.changed() => {
                check(&Plain::written(self)).map_err(|_| Error::Limit)
            }
            answer => answer,
        }
    }
    pub(crate) fn check_slots(&self) -> Result<(), Error> {
        self.either(|plain| {
            let ranges = self.checked_ranges(&Declared::new(plain))?;
            solve(plain.graph().slot_sizes()?, &ranges)
        })
    }
    /// All rules but the one on the slots, which binds the rows of one design.
    pub(crate) fn check_rows(&self) -> Result<(), Error> {
        self.either(|plain| self.check_plain_rows(plain))
    }
    fn check_plain_rows(&self, plain: &Plain) -> Result<(), Error> {
        let declared = Declared::new(plain);
        let resolved = self.resolved(plain, &declared)?;
        if let Err(e) = resolved.check_resolved_ports(None, &declared) {
            // Lines 3351, 3382. The types may still agree by what the ranges and the
            // slots say about their sizes. This is the only way that needs a proof.
            let equal = Declared::new(plain);
            let dims = plain.graph().dims().into_iter().chain(resolved.dims());
            let names = equal.names(dims.collect(), &[]);
            // A length that is the same as another one is so in every size that names it.
            let other = |name: &str| match names.proven.get(&Dim::Var(name.into())) {
                Some(Dim::Var(other)) => Some(other.clone()),
                _ => None,
            };
            let inside = |d: &Dim| {
                let mut parts = vec![];
                symbols(d, &mut parts);
                let some = parts.iter().any(|name| other(name).is_some());
                some.then(|| d.renamed(&|name| other(name).unwrap_or(name.into())))
            };
            let check = |names: &HashMap<Dim, Dim>, refusal: &Error| {
                if names.is_empty() {
                    return Err(refusal.clone());
                }
                let size = |d: &mut Dim| {
                    if let Some(name) = names.get(d) {
                        *d = name.clone()
                    }
                    // Such a name may be a sum with that length too.
                    if let Some(named) = inside(d) {
                        *d = named
                    }
                };
                let named = resolved.with_sizes(&size, Some(&declared));
                // Choice. The first way may have taken all the work, also for a size that has
                // a better name now.
                let declared = Declared::new(plain);
                named
                    .map_err(|_| refusal.clone())?
                    .check_resolved_ports(Some(&resolved), &declared)
            };
            if let Err(e) = check(&names.proven, &e) {
                // Line 3354. A pair without an answer is no mismatch. The refusal stands
                // if it does not rest on such a pair.
                let perhaps = names.perhaps.as_ref();
                return Err(match perhaps.map(|names| check(names, &Error::Limit)) {
                    None => e,
                    Some(Err(other)) if other == e => e,
                    Some(_) => Error::Limit,
                });
            }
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
    /// The declared range of each symbol, wherever the design declares it.
    fn declared(&self) -> Ranges {
        let mut ranges = Ranges::new();
        self.dims().iter().for_each(|d| d.declare(&mut ranges));
        ranges
    }
    /// Whether the other design, which has more types, allows all lengths that this one
    /// declares for the symbols in its sizes.
    fn allows(&self, more: &Self) -> bool {
        let [own, all] = [self, more].map(Self::declared);
        let range =
            |ranges: &Ranges, name: &str| ranges.get(name).copied().unwrap_or((0, u32::MAX));
        let free = Declared::known(Domain::of([], &[], Ranges::new()));
        self.dims().into_iter().all(|d| {
            let size = d.normal();
            let mut names = vec![];
            symbols(&size, &mut names);
            names.into_iter().all(|name| {
                if range(&own, name) == range(&all, name) {
                    return true;
                }
                // A division can hide a cancellation even in normal form. Prove it
                // for all lengths, without the ranges or the limits of either design.
                let [a, b] = [0, 1].map(|side| {
                    size.renamed(&|n| format!("{}:{n}", if n == name { side } else { 2 }))
                });
                free.same((1, &[a]), (1, &[b])) == Some(Answer::Yes(()))
            })
        })
    }
    /// The declared range of each symbol, after a check of every type.
    pub(crate) fn ranges(&self) -> Result<Ranges, Error> {
        self.either(|plain| self.checked_ranges(&Declared::new(plain)))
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
        self.either(|plain| self.resolved(plain, &Declared::new(plain)))
    }
    fn resolved(
        &self,
        plain: &Plain,
        declared: &Declared,
    ) -> Result<std::borrow::Cow<'_, Self>, Error> {
        let pins: std::collections::BTreeMap<_, _> = self
            .checked_ranges(declared)?
            .into_iter()
            .filter_map(|(name, (lo, hi))| (lo == hi).then_some((name, lo)))
            .collect();
        // Each step has its own check, so a size with numbers that are too large as they are
        // written is refused as before.
        let mut resolved = std::borrow::Cow::Borrowed(self);
        if !pins.is_empty() {
            let size = |d: &mut Dim| d.specialize(&pins);
            resolved = std::borrow::Cow::Owned(self.with_sizes(&size, Some(declared))?)
        }
        if plain.changed() && !resolved.dims().iter().all(|d| d.is_normal()) {
            let size = |d: &mut Dim| *d = d.plain();
            resolved = std::borrow::Cow::Owned(resolved.with_sizes(&size, Some(declared))?)
        }
        Ok(resolved)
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

    /// The rules of each row. The same graph with other words for its sizes says as much about
    /// a row, so one of the two is enough.
    fn check_resolved_ports(&self, same: Option<&Self>, declared: &Declared) -> Result<(), Error> {
        let mut defs = HashMap::new();
        let mut ranges = Ranges::new();
        for (i, row) in self.rows.iter().enumerate() {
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
            if let Err(e) = self.check_ports(row, op, &args, &mut ranges, declared) {
                let same = same.ok_or(e.clone())?;
                same.check_row(i, declared).map_err(|_| e)?
            }
        }
        self.check_classes()?;
        self.trace()?;
        Ok(())
    }
    fn check_row(&self, i: usize, declared: &Declared) -> Result<(), Error> {
        let row = &self.rows[i];
        let Kind::Op(op) = &row.kind else {
            return Ok(());
        };
        let operands = row.links[row.regions..].iter();
        let args = operands.map(|&j| self.value_type(j));
        let args = args.collect::<Result<Vec<_>, _>>()?;
        self.check_ports(row, op, &args, &mut Ranges::new(), declared)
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
            Self::Tensor(_, dims) => {
                let first = dims.first().cloned();
                dims.iter_mut().for_each(size);
                // The reserved form, which has one size, is one only as it is written, or if the
                // ranges leave the size no other value.
                if crate::ports::marker(self)
                    && let (Self::Tensor(_, dims), Some(first)) = (&mut *self, first)
                    && first.normal() == dims[0]
                {
                    *dims = vec![first]
                }
            }
            Self::Set(t) | Self::Dist(t) | Self::State(t) => t.with_sizes(size, declared)?,
            _ => (),
        }
        declared.map_or(Ok(()), |declared| {
            self.check(false, &mut Ranges::new(), declared)
        })
    }
}
/// The parts of a sum, each with its factor. A number is the one of so many ones.
type Terms = BTreeMap<Dim, i128>;
/// Choice. A larger factor stays outside of its sum, so no part of the sum becomes too
/// large for the arithmetic.
fn small(n: Option<i128>) -> bool {
    n.is_some_and(|n| n.unsigned_abs() <= 1 << 48)
}
/// Choice. A larger size stays as it is written. Without a limit, a size in which each part
/// stands two times could grow with every level.
const PARTS: usize = 256;
/// Whether another form of a sum may stand for it: it is not much longer, and no part of it is
/// too large for the arithmetic, whatever the lengths are.
fn may_stand(terms: &Terms, before: &Terms) -> bool {
    /// The number of parts, and how far from zero any of them may be.
    fn most(d: &Dim) -> Option<(usize, i128)> {
        let (parts, far) = match d {
            Dim::Lit(n) => (0, i128::from(*n)),
            Dim::Var(_) => (0, 1 << 32),
            Dim::Product(..) => (0, 1 << 64),
            Dim::Add(a, b) => {
                let (a, b) = (most(a)?, most(b)?);
                (a.0 + b.0, a.1.checked_add(b.1)?)
            }
            Dim::Scale(n, a) => {
                let (parts, far) = most(a)?;
                (parts, far.checked_mul(i128::from(*n).abs())?)
            }
            Dim::FloorDiv(a, k) => {
                let (parts, far) = most(a)?;
                (parts, far / i128::from(k.get()) + 1)
            }
            Dim::Mod(a, k) => (most(a)?.0, k.get().into()),
        };
        Some((parts + 1, far))
    }
    // A part that is in both is no reason.
    let all = |terms: &Terms, other: &Terms| {
        let mut terms = terms.iter().filter(|&(d, n)| other.get(d) != Some(n));
        terms.try_fold((0, 0i128), |all, (d, n)| {
            let (parts, far) = most(d)?;
            let far = all.1.checked_add(far.checked_mul(n.abs())?)?;
            small(Some(*n)).then_some((all.0 + parts, far))
        })
    };
    let parts = all(before, terms).map_or(0, |(parts, _)| parts);
    all(terms, before).is_some_and(|(more, _)| more <= parts.max(PARTS))
}
/// The parts of a sum that `Dim::sum` has made.
fn unsummed(d: &Dim) -> Terms {
    let (mut out, mut todo) = (Terms::new(), vec![d]);
    while let Some(d) = todo.pop() {
        let (d, n) = match d {
            Dim::Add(a, b) => {
                todo.extend([&**a, &**b]);
                continue;
            }
            Dim::Lit(n) => (Dim::Lit(1), (*n).into()),
            Dim::Scale(n, d) => match **d {
                Dim::Lit(m) => (Dim::Lit(1), i128::from(*n) * i128::from(m)),
                _ => ((**d).clone(), (*n).into()),
            },
            d => (d.clone(), 1),
        };
        plus(&mut out, [(d, n)].into(), 1)
    }
    out
}
fn plus(sum: &mut Terms, more: Terms, factor: i128) {
    for (d, n) in more {
        *sum.entry(d).or_default() += n * factor
    }
    sum.retain(|_, n| *n != 0)
}
/// A sum with a quotient, or with the remainder of the same division, as one of them: a size
/// is the quotient so many times and the remainder.
fn settled(sum: Terms) -> Terms {
    let one = |(d, n): (&Dim, &i128)| match d {
        Dim::Mod(..) => sum.len() > 1,
        Dim::FloorDiv(_, k) => sum.len() > 1 && n % i128::from(k.get()) == 0,
        _ => false,
    };
    if !sum.iter().any(one) {
        return sum;
    }
    let mut out = sum.clone();
    // Without any remainder first, where the quotient says it.
    for (d, &n) in &sum {
        if let Dim::Mod(a, k) = d {
            let by = i128::from(k.get());
            let mut inner = unsummed(a);
            let quotient = Dim::FloorDiv(a.clone(), *k);
            if small(n.checked_mul(by)) && inner.values().all(|m| small(m.checked_mul(n))) {
                inner.values_mut().for_each(|m| *m *= n);
                plus(&mut inner, [(quotient, -n * by)].into(), 1);
                if may_stand(&inner, &Terms::new()) {
                    // One before it may have added more of it.
                    plus(&mut inner, [(d.clone(), -n)].into(), 1);
                    plus(&mut out, inner, 1)
                }
            }
        }
    }
    // Then with one where all of its size is there.
    for (d, n) in out.clone().into_iter().rev() {
        if let Dim::FloorDiv(a, k) = &d
            && n % i128::from(k.get()) == 0
        {
            let times = -n / i128::from(k.get());
            let inner = unsummed(a);
            if !inner.values().all(|m| small(m.checked_mul(times))) {
                continue;
            }
            let there = inner.iter().filter(|(d, _)| !matches!(d, Dim::Lit(_)));
            let mut there = there.map(|(d, m)| (out.get(d).copied().unwrap_or(0), m * times));
            if there.all(|(n, m)| n.signum() == m.signum() && n.abs() >= m.abs()) {
                plus(&mut out, inner, -times);
                plus(&mut out, [(d.clone(), -n)].into(), 1);
                plus(&mut out, [(Dim::Mod(a.clone(), *k), times)].into(), 1)
            }
        }
    }
    if may_stand(&out, &sum) { out } else { sum }
}
/// The quotient of this sum and a number, or the remainder. What is a multiple of the number
/// is in the quotient and not in the remainder, and both have no common divisor.
fn divided(terms: Terms, k: NonZeroU64, quotient: bool) -> Terms {
    let written = |terms: Terms| {
        let whole = Box::new(Dim::sum(terms));
        Terms::from([match quotient {
            true => (Dim::FloorDiv(whole, k), 1),
            false => (Dim::Mod(whole, k), 1),
        }])
    };
    let by = i128::from(k.get());
    let one = Dim::Lit(1);
    // A number, also one by a divisor that is not small.
    let number = terms.get(&one).copied().unwrap_or(0);
    if terms.keys().all(|d| *d == one) {
        let n = match quotient {
            true => number.div_euclid(by),
            false => number.rem_euclid(by),
        };
        if small(Some(n)) {
            return [(one, n)].into_iter().filter(|(_, n)| *n != 0).collect();
        }
    }
    if by == 1 {
        return if quotient { terms } else { Terms::new() };
    }
    let factors = terms.iter().filter(|(d, _)| **d != one).map(|(_, &n)| n);
    let sums = |d: &Dim| matches!(d, Dim::Add(..) | Dim::Scale(..) | Dim::Mod(..));
    let reduced = terms
        .iter()
        .all(|(d, n)| (0..by).contains(n) && (quotient || !sums(d)));
    let reduced = reduced && factors.fold(by, crate::slots::common) == 1;
    if reduced || !small(Some(by)) {
        return written(terms);
    }
    let (mut out, mut inner) = (Terms::new(), Terms::new());
    let mut todo: Vec<_> = terms.clone().into_iter().collect();
    while let Some((d, n)) = todo.pop() {
        // It may be a multiple only together with the ones before it.
        let n = n + inner.remove(&d).unwrap_or(0);
        plus(&mut out, [(d.clone(), n.div_euclid(by))].into(), 1);
        let n = n.rem_euclid(by);
        let open = match &d {
            _ if n == 0 => continue,
            Dim::Add(..) | Dim::Scale(..) => Some(unsummed(&d)),
            // The rest of a rest by a multiple of the number is the rest of its size.
            Dim::Mod(a, m) if !quotient && i128::from(m.get()) % by * n % by == 0 => {
                Some(unsummed(a))
            }
            _ => None,
        };
        let open = open.filter(|open| open.values().all(|m| small(m.checked_mul(n))));
        match open {
            Some(open) => todo.extend(open.into_iter().map(|(d, m)| (d, m * n))),
            None => drop(inner.insert(d, n)),
        }
    }
    let factors = inner.iter().filter(|(d, _)| **d != one).map(|(_, &n)| n);
    let factor = factors.fold(by, crate::slots::common);
    let rest = inner.get(&one).copied().unwrap_or(0) % factor;
    plus(&mut inner, [(one.clone(), -rest)].into(), 1);
    inner.values_mut().for_each(|n| *n /= factor);
    let left = NonZeroU64::new((by / factor) as u64).expect("a divisor of the number");
    let (whole, one_left) = (Box::new(Dim::sum(inner.clone())), left.get() == 1);
    if quotient {
        match one_left {
            true => plus(&mut out, inner, 1),
            false if inner.is_empty() => (),
            false => plus(&mut out, [(Dim::FloorDiv(whole, left), 1)].into(), 1),
        }
    } else {
        out = [(one, rest)].into();
        if !one_left && !inner.is_empty() {
            plus(&mut out, [(Dim::Mod(whole, left), factor)].into(), 1)
        }
        out.retain(|_, n| *n != 0);
    }
    let out = settled(out);
    if may_stand(&out, &terms) {
        out
    } else {
        written(terms)
    }
}
impl Dim {
    /// This size with other names. It is written as a sum without the terms that cancel or
    /// that are zero, so they say nothing in a comparison. A product has no range of its
    /// own there: the one of a length is what its design declares, wherever it is used.
    pub(crate) fn renamed(&self, name: &impl Fn(&str) -> String) -> Self {
        let mut d = Self::sum(self.terms(name));
        if d.is_normal() {
            return d;
        }
        // Choice. What was too large the first time may be small after it, so the same size
        // comes from the result again.
        for _ in 0..16 {
            let next = Self::sum(d.terms(&|name| name.into()));
            if next == d {
                break;
            }
            d = next
        }
        // A sum may be deeper than what it stands for, and there is a limit.
        if d.depth() > MAX_TYPE_DEPTH && d.depth() > self.depth() {
            d = self.clone();
            d.rename(name)
        }
        d
    }
    fn rename(&mut self, name: &impl Fn(&str) -> String) {
        match self {
            Self::Lit(_) => (),
            Self::Var(v) => *v = name(v),
            Self::Add(a, b) => {
                a.rename(name);
                b.rename(name)
            }
            Self::Scale(_, a) | Self::FloorDiv(a, _) | Self::Mod(a, _) => a.rename(name),
            Self::Product(a, b) => [a, b].into_iter().for_each(|v| v.name = name(&v.name)),
        }
    }
    fn sum(terms: BTreeMap<Self, i128>) -> Self {
        let mut parts = BTreeSet::new();
        for (part, n) in terms {
            let part = match (part, n as i64) {
                (part, 1) => part,
                (Self::Lit(1), n) if u32::try_from(n).is_ok() => Self::Lit(n as u32),
                (part, n) => Self::Scale(n, Box::new(part)),
            };
            parts.insert((part.depth(), part));
        }
        // The deepest parts are added last, so the sum is not deeper than it was.
        while let Some((_, a)) = parts.pop_first() {
            let Some((depth, b)) = parts.pop_first() else {
                return a;
            };
            parts.insert((depth + 1, Self::Add(Box::new(a), Box::new(b))));
        }
        Self::Lit(0)
    }
    /// Whether it is in its normal form at first sight.
    fn is_normal(&self) -> bool {
        matches!(self, Self::Lit(_) | Self::Var(_))
    }
    /// The same with the names it has.
    pub(crate) fn normal(&self) -> Self {
        if self.is_normal() {
            return self.clone();
        }
        self.renamed(&|name| name.into())
    }
    /// The normal form, or the size as it is written if only that one stays within the limit
    /// of the arithmetic. A part that is always zero may have kept the written one there.
    fn plain(&self) -> Self {
        let normal = self.normal();
        match normal.extent(&Default::default()) {
            Err(Error::Limit) => self.clone(),
            _ => normal,
        }
    }
    /// The parts of the sum, each with its factor. None is zero.
    fn terms(&self, name: &impl Fn(&str) -> String) -> Terms {
        let one = |d, n| Terms::from([(d, n)]);
        let whole = |terms| Box::new(Self::sum(terms));
        let mut terms = match self {
            Self::Lit(n) => one(Self::Lit(1), (*n).into()),
            Self::Var(v) => one(Self::Var(name(v)), 1),
            Self::Add(a, b) => {
                let (mut sum, more) = (a.terms(name), b.terms(name));
                let now = |d| sum.get(d).copied().unwrap_or(0);
                if more.iter().all(|(d, &n)| small(now(d).checked_add(n))) {
                    plus(&mut sum, more, 1);
                    settled(sum)
                } else {
                    one(Self::Add(whole(sum), whole(more)), 1)
                }
            }
            Self::Scale(k, a) => {
                let terms = a.terms(name);
                let by = i128::from(*k);
                let more = |(d, n): (&Self, &i128)| {
                    let n = n.checked_mul(by).filter(|&n| small(Some(n)))?;
                    Some((d.clone(), n))
                };
                let more: Option<Terms> = terms.iter().map(more).collect();
                // What is too large already may still cancel.
                let large = || !may_stand(&terms, &Terms::new());
                match more.filter(|more| by == 0 || may_stand(more, &terms) || large()) {
                    Some(more) => more,
                    None => one(Self::Scale(*k, whole(terms)), 1),
                }
            }
            Self::FloorDiv(a, k) | Self::Mod(a, k) => {
                divided(a.terms(name), *k, matches!(self, Self::FloorDiv(..)))
            }
            Self::Product(a, b) => {
                let mut names = [a, b].map(|v| name(&v.name));
                names.sort_unstable();
                let [a, b] = names.map(|name| BoundedDim {
                    name,
                    min: 0,
                    max: u32::MAX,
                });
                one(Self::Product(a, b), 1)
            }
        };
        terms.retain(|_, n| *n != 0);
        terms
    }
    fn depth(&self) -> usize {
        1 + match self {
            Self::Add(a, b) => a.depth().max(b.depth()),
            Self::Scale(_, a) | Self::FloorDiv(a, _) | Self::Mod(a, _) => a.depth(),
            Self::Lit(_) | Self::Var(_) | Self::Product(..) => 0,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The length with this number added.
    fn more(name: &str, n: u32) -> Dim {
        Dim::Add(Box::new(Dim::Var(name.into())), Box::new(Dim::Lit(n)))
    }

    /// What is kept has the same limit as the work. The pairs before it have their answer,
    /// and all pairs after it have none.
    #[test]
    fn declared_sizes_after_the_limit_are_one_number() {
        const COUNT: u32 = 300;
        // No sample has a value of these, so each pair is open.
        let large = |n| {
            let huge = |d| Dim::Scale(1 << 62, Box::new(d));
            Dim::Add(
                Box::new(huge(huge(Dim::Lit(8)))),
                Box::new(Dim::Lit(n + 1000)),
            )
        };
        let rows: Vec<_> = (0..COUNT).map(Dim::Lit).collect();
        for open in [true, false] {
            let others = (0..COUNT).map(|n| if open { large(n) } else { more("T", n) });
            let others: Vec<_> = others.collect();
            let facts = Declared::known(Domain::of([], &[], Ranges::new()));
            facts.fuel.set(10_000);
            let names = facts.names(rows.iter().collect(), &others);
            let kept: usize = names.open.values().map(|open| open.names.len()).sum();
            assert!(kept <= 10_000, "{kept}");
            let last = &rows[COUNT as usize - 1];
            assert_eq!(names.same(&others[299], last), Answer::Unknown);
            assert_eq!(names.same(last, &others[299]), Answer::Unknown);
            let first = if open { Answer::Unknown } else { Answer::No };
            assert_eq!(names.same(&others[0], last), first);
            // The size that the limit cuts has its answers before it, and none after it.
            let all: BTreeMap<_, _> = names.open.iter().collect();
            let mut all = all.into_iter().map(|(d, open)| (d, open.rest));
            let (d, rest) = all.find(|&(_, rest)| rest < rows.len()).unwrap();
            assert!(rest > 0, "the limit cuts between two sizes");
            assert_eq!(names.same(d, &rows[rest - 1]), first);
            assert_eq!(names.same(d, &rows[rest]), Answer::Unknown);
        }
    }

    /// Lengths that tell two sizes apart do so also when there is no fuel to keep them.
    #[test]
    fn sizes_told_apart_at_the_limit_stay_apart() {
        let var = |name: &str| Dim::Var(name.into());
        // The first samples give one here, and only the greatest length gives two.
        let rest = Dim::Mod(Box::new(var("T")), 4_294_967_293.try_into().unwrap());
        let rows = [Dim::Lit(1), var("A"), rest];
        let others = ["X", "Y", "Z"].map(var);
        for fuel in [16, 1 << 22] {
            let facts = Declared::known(Domain::of([], &[], Ranges::new()));
            facts.fuel.set(fuel);
            let names = facts.names(rows.iter().collect(), &others);
            assert_eq!(names.same(&rows[0], &rows[2]), Answer::No, "{fuel}");
            assert_eq!(names.same(&rows[2], &rows[0]), Answer::No, "{fuel}");
        }
    }

    /// The same for the pairs of ports. The same words on both sides need no fuel, and no
    /// other size is told apart when some pairs were not compared.
    #[test]
    fn ports_after_the_limit_are_one_answer() {
        const COUNT: u32 = 300;
        let ty = |d: &Dim| Type::f32([d.clone()]);
        let [one, two] = ["T", "U"].map(|name| {
            let mut graph = AirBuilder::new();
            graph.op(Op::builtin("weight", ty(&Dim::Var(name.into())), 0), &[]);
            graph
        });
        let compare = |fuel| {
            let mut links = Links::new(&one, &two);
            links.fuel = fuel;
            for n in 1..=COUNT {
                links.port(&ty(&more("T", n)), &ty(&more("T", n)));
                (1..=COUNT).for_each(|k| links.port(&ty(&more("T", n)), &ty(&more("U", k))));
            }
            links
        };
        let links = compare(10_000);
        assert!(links.seen.len() + links.open.sizes.len() <= 10_000 / Declared::ASK);
        assert_eq!(links.proven.sizes.len(), COUNT as usize);
        assert!(links.open());
        for (fuel, same, possible) in [
            (0, Answer::Unknown, Answer::Unknown),
            (1 << 23, Answer::No, Answer::Yes(())),
        ] {
            let mut links = Links::new(&one, &two);
            links.fuel = fuel;
            links.port(&ty(&more("T", 1)), &ty(&more("U", 2)));
            let part = |graph, links| Part {
                graph,
                beside: None,
                links,
            };
            let between = Between::new(vec![part(&one, Links::default()), part(&two, links)]);
            let [a, b] = ["T", "U"].map(|name| ty(&Dim::Var(name.into())));
            assert_eq!(between.same([0, 1], &a, &b), same);
            assert_eq!(between.possible(), possible);
        }
    }

    /// A sum without what cancels has the same value for all lengths, and one more pass
    /// changes nothing.
    #[test]
    fn a_normal_size_has_the_same_value() {
        let mut state = 7u64;
        let mut next = |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) % n
        };
        let (mut more, mut fewer) = (0, 0);
        for round in 0..20_000 {
            // Every second one has small numbers only, where much more cancels.
            let kinds = [[8, 9], [6, 5]][round % 2];
            let mut parts: Vec<Dim> = vec![];
            for _ in 0..2 + next(12) {
                let name = ["T", "U", "V"][next(3) as usize];
                let factor = |name: &str| BoundedDim {
                    name: name.into(),
                    min: 0,
                    max: u32::MAX - 1,
                };
                let part = match next(4) {
                    0 => Dim::Lit([0, 1, 5, 7, 1000, u32::MAX - 1, u32::MAX][next(7) as usize]),
                    1 => Dim::Product(factor(name), factor("T")),
                    _ => Dim::Var(name.into()),
                };
                parts.push(part);
            }
            while parts.len() > 1 {
                let a = parts.swap_remove(next(parts.len() as u64) as usize);
                let k = [1, 2, 3, 4, 6, 12, 1 << 40, u64::MAX][next(kinds[0]) as usize];
                let k = NonZeroU64::new(k).unwrap();
                let n = [0, 1, -1, 2, -3, 1 << 31, -5 << 32, i64::MAX, i64::MIN];
                let n = n[next(kinds[1]) as usize];
                let d = match next(6) {
                    0 => Dim::FloorDiv(Box::new(a), k),
                    1 => Dim::Mod(Box::new(a), k),
                    2 => Dim::Scale(n, Box::new(a)),
                    _ => {
                        let b = parts.swap_remove(next(parts.len() as u64) as usize);
                        Dim::Add(Box::new(a), Box::new(b))
                    }
                };
                parts.push(d)
            }
            let (d, normal) = (&parts[0], parts[0].normal());
            assert_eq!(normal.normal(), normal, "{round} {d:?}");
            for _ in 0..4 {
                let length = |i: u64| [0, 1, 5, 7, 10, 23, 1000, u32::MAX - 1][i as usize];
                let lengths = ["T", "U", "V"].map(|name| (name.into(), length(next(8))));
                let lengths = lengths.into();
                // A size may be too large for the arithmetic only until something cancels.
                // Terms above 128 bits have no value, unless they cancel.
                match [d, &normal].map(|d| d.extent(&lengths)) {
                    [a, b] if a == b => (),
                    [Err(Error::Limit), _] => more += 1,
                    [Err(_), Err(Error::Limit)] => fewer += 1,
                    [a, b] => panic!("{a:?} {b:?} {d:?}"),
                }
            }
        }
        assert!(more > 10 * fewer, "{more} {fewer}");
    }

    /// The deepest size that a design may have, with a sum on each level.
    #[test]
    fn a_deep_size_is_not_deeper_as_a_sum() {
        let two = NonZeroU64::new(2).unwrap();
        let mut d = Dim::Var("T".into());
        while d.depth() + 2 < MAX_TYPE_DEPTH {
            let sum = Dim::Add(Box::new(d), Box::new(Dim::Var("U".into())));
            d = Dim::FloorDiv(Box::new(sum), two)
        }
        assert_eq!(d.normal().depth(), d.depth());
        let more = (0..200u32).map(|i| Dim::Var(format!("n{i}")));
        let sum = more.fold(Dim::Lit(1), |a, b| Dim::Add(Box::new(a), Box::new(b)));
        assert!(sum.normal().depth() < 12);
    }
}
