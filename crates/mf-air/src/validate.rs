//! Validate before allocating a single arena class. All traversal of links is
//! iterative. Dimensions and structured types on the original wire are flat.
use crate::graph::{first, join};
use crate::lengths::{Lengths, fit, symbols};
use crate::slots::solve;
use crate::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub(crate) type Ranges = HashMap<String, (u32, u32)>;
/// The second number less the first one.
fn gap(a: &Dim, b: &Dim) -> Dim {
    let minus = Dim::Scale(-1, Box::new(a.clone()));
    Dim::Add(Box::new(b.clone()), Box::new(minus))
}
/// Add one more declared range. The answer says whether a value is left.
fn meet(ranges: &mut Ranges, v: &BoundedDim) -> bool {
    let range = ranges.entry(v.name.clone()).or_insert((v.min, v.max));
    *range = (range.0.max(v.min), range.1.min(v.max));
    range.0 <= range.1
}
/// The lengths that a graph allows: those within the declared ranges that give each
/// of its arrays sizes from zero to the greatest `u64` and each slot one size
/// (3351, 3471, 4345).
pub(crate) struct Domain<'a> {
    pub ranges: Ranges,
    /// The sizes that are equal, and each size that some lengths within the ranges
    /// put outside.
    pub limits: Vec<BTreeSet<&'a Dim>>,
    /// Whether the slots alone allow no lengths. They have their own refusal.
    broken: bool,
    /// The limits that name each symbol.
    named: HashMap<&'a str, Vec<usize>>,
}
impl<'a> Domain<'a> {
    fn new(graph: &'a AirBuilder) -> Self {
        let dims = graph.dims();
        let mut ranges = Ranges::new();
        dims.iter().for_each(|d| d.declare(&mut ranges));
        let possible = |d: &Dim| {
            crate::lengths::span(d, &ranges)
                .is_ok_and(|(min, max)| min >= 0 && max <= u64::MAX.into())
        };
        let limits = dims.into_iter().filter(|d| !possible(d));
        let mut limits: BTreeSet<BTreeSet<_>> = limits.map(|d| [d].into()).collect();
        let slots = graph.slot_sizes();
        let broken = match &slots {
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
        Self {
            ranges,
            limits,
            broken,
            named,
        }
    }
    /// The greatest lengths, if they make all of these sizes positive.
    fn greatest(&self, dims: &[&Dim]) -> Result<Option<Lengths>, Error> {
        let mut names = vec![];
        dims.iter().for_each(|d| symbols(d, &mut names));
        let length = |name: &str| self.ranges.get(name).map_or(u32::MAX, |range| range.1);
        let lengths = names.into_iter().map(|name| (name.into(), length(name)));
        let lengths = lengths.collect();
        for d in dims {
            match d.extent(&lengths) {
                Ok(Some(1..)) => (),
                Err(Error::Limit) => return Err(Error::Limit),
                _ => return Ok(None),
            }
        }
        Ok(Some(lengths))
    }
    /// The limits that have to do with these sizes, also through other limits.
    fn around(&self, dims: &[&Dim], fuel: &mut usize) -> Result<Vec<&BTreeSet<&'a Dim>>, Error> {
        let mut todo = vec![];
        dims.iter().for_each(|d| symbols(d, &mut todo));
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
    graph: &'a AirBuilder,
    domain: OnceCell<Domain<'a>>,
    /// Lengths that the graph allows, from the answers so far. They answer most
    /// questions that come later.
    found: RefCell<Lengths>,
    /// Choice of fuel, for all shapes of the graph.
    fuel: Cell<usize>,
}
impl<'a> Declared<'a> {
    pub fn new(graph: &'a AirBuilder) -> Self {
        Self {
            graph,
            domain: OnceCell::new(),
            found: RefCell::default(),
            fuel: Cell::new(1 << 22),
        }
    }
    /// Take this much fuel, if there is enough.
    pub fn spend(&self, work: usize) -> Option<()> {
        self.fuel.set(self.fuel.get().checked_sub(work)?);
        Some(())
    }
    pub fn domain(&self) -> &Domain<'a> {
        self.domain.get_or_init(|| Domain::new(self.graph))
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
        let mut fuel = self.fuel.get();
        let found = domain
            .around(&open, &mut fuel)
            .and_then(|limits| self.positive(&open, &limits, &mut fuel));
        self.fuel.set(fuel);
        Ok(match found? {
            Ok(lengths) => {
                self.found.borrow_mut().extend(lengths);
                false
            }
            Err(allowed) => allowed,
        })
    }
    /// Some lengths that make these sizes positive, or whether the limits allow any.
    fn positive(
        &self,
        dims: &[&Dim],
        limits: &[&BTreeSet<&Dim>],
        fuel: &mut usize,
    ) -> Result<Result<Lengths, bool>, Error> {
        let domain = self.domain();
        // Without a limit any lengths do. The greatest ones answer most questions.
        if limits.is_empty()
            && let Some(lengths) = domain.greatest(dims)?
        {
            return Ok(Ok(lengths));
        }
        let sets = |least| -> BTreeSet<_> {
            let limits = limits.iter().map(|&set| (least, set.clone()));
            limits.collect()
        };
        let ask = |least, fuel: &mut usize| {
            let mut sets = sets(least);
            sets.extend(dims.iter().map(|&d| (1, [d].into())));
            fit(&sets, &domain.ranges, fuel)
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
        Ok(Err(fit(&sets(0), &domain.ranges, fuel)?.is_some()))
    }
    /// Lengths that the graph allows and that make the first size less than the other
    /// one, if there are any. No size is above the greatest `u64`.
    fn less(&self, a: &Dim, b: &Dim) -> Result<Option<Lengths>, Error> {
        self.above(&gap(a, b))
    }
    /// Lengths that the graph allows and that give this number a value from one to the
    /// greatest `u64`, if there are any.
    fn above(&self, number: &Dim) -> Result<Option<Lengths>, Error> {
        match number.extent(&Default::default()) {
            Ok(None) => (),
            Ok(Some(1..)) => return Ok(Some(Lengths::new())),
            Err(Error::Limit) => return Err(Error::Limit),
            _ => return Ok(None),
        }
        let domain = self.domain();
        if domain.broken {
            return Err(Error::Limit);
        }
        let mut fuel = self.fuel.get();
        let found = domain
            .around(&[number], &mut fuel)
            .and_then(|limits| self.positive(&[number], &limits, &mut fuel));
        self.fuel.set(fuel);
        match found? {
            Ok(lengths) => Ok(Some(lengths)),
            Err(true) => Ok(None),
            // Without any lengths, nothing about a size follows.
            Err(false) => Err(Error::Limit),
        }
    }
    /// Lines 3351, 3382. Whether two numbers of elements are the same for all lengths
    /// that the graph allows. What needs too much work is not.
    pub fn same(&self, a: &Dim, b: &Dim) -> bool {
        // Such a number may be far above the greatest size, and a question sees a
        // value of at most 64 bits. So the higher bits of the gap count too, up to
        // the 127 that the solver calculates with.
        let none = |number: &Dim| matches!(self.above(number), Ok(None));
        let higher = |number: Dim| number.floor_div(1 << 62).ok();
        let equal = |gap: Dim| {
            let parts = std::iter::successors(Some(gap), |part| higher(part.clone()));
            parts.take(3).all(|part| none(&part))
        };
        equal(gap(a, b)) && equal(gap(b, a))
    }
    /// One name for all of these sizes that are the same, a number if they are one.
    /// The sizes of one slot are. Of the others, only those need a proof that have
    /// the same value for the lengths in `samples`.
    fn names(&self, dims: BTreeSet<&Dim>) -> HashMap<Dim, Dim> {
        let domain = self.domain();
        let limits = domain.limits.iter().map(|set| (0, set.clone())).collect();
        let mut fuel = self.fuel.get();
        let found = fit(&limits, &domain.ranges, &mut fuel);
        self.fuel.set(fuel);
        if domain.broken || found == Ok(None) {
            return HashMap::new();
        }
        // The first one of a group gives the name. The order is always the same.
        let mut dims: Vec<_> = dims.into_iter().collect();
        dims.sort_by_key(|d| match d {
            Dim::Lit(_) => 0,
            Dim::Var(_) => 1,
            _ => 2,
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
            let name = match proved.get(one).unwrap_or(one) {
                // Only the old marker is written with this number alone.
                most @ Dim::Lit(u32::MAX) => Dim::Scale(1, Box::new(most.clone())),
                name => name.clone(),
            };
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
}
impl Type {
    fn dims<'a>(&'a self, out: &mut Vec<&'a Dim>) {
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
                                None if declared.empty(dims) => empty = true,
                                None => return Err(Error::Limit),
                            }
                        }
                    }
                    let bytes = usize::from(selected.bits()).div_ceil(8);
                    if !empty && volume.checked_mul(bytes).is_none() && !declared.empty(dims) {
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
            let named = resolved.with_sizes(&size, &declared).map_err(|_| e)?;
            named.check_resolved_ports(&declared)?
        }
        self.check_opaque()
    }

    /// All sizes that the graph names.
    fn dims(&self) -> Vec<&Dim> {
        let mut dims = vec![];
        for row in &self.rows {
            match &row.kind {
                Kind::Region(params) => params.iter().for_each(|t| t.dims(&mut dims)),
                Kind::Op(op) => {
                    op.ty.dims(&mut dims);
                    if let Some(Control::Scan { steps, .. }) = &op.control {
                        dims.push(steps)
                    }
                    let inputs = op.opaque.iter().flat_map(|boundary| &boundary.inputs);
                    inputs.for_each(|t| t.dims(&mut dims))
                }
            }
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
        let resolved = self.with_sizes(&|d: &mut Dim| d.specialize(&pins), declared)?;
        Ok(std::borrow::Cow::Owned(resolved))
    }
    /// The same rows with other words for their sizes.
    fn with_sizes(&self, size: &impl Fn(&mut Dim), declared: &Declared) -> Result<Self, Error> {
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
    fn with_sizes(&mut self, size: &impl Fn(&mut Dim), declared: &Declared) -> Result<(), Error> {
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
        self.check(false, &mut Ranges::new(), declared)
    }
}
impl Dim {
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
