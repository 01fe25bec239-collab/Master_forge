use crate::memory::{Charge, Memory, scratch};
use crate::validate::{Declared, Plain};
use crate::{Dim, Error, MeaningDigest, RootId, Type};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Numerics {
    Elementwise,
    Reduction(u32),
    Recurrence,
    Softmax,
    Opaque,
}
impl Numerics {
    /// Whether the result comes from an accumulator with a precision floor.
    pub(crate) fn sums(&self) -> bool {
        matches!(self, Self::Reduction(_) | Self::Softmax)
    }
}

/// An immutable definition supplied by the caller's profile. The name includes
/// any dialect qualification. No function pointers or executable code.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Definition {
    /// None for a built-in. A custom definition fixes its result arity.
    pub external_outputs: Option<usize>,
    pub name: String,
    pub version: u16,
    pub rule: String,
    pub effect: String,
    pub respects_nan: bool,
    pub reference: [u8; 32],
    pub numerics: Numerics,
    pub commutative_operands: Vec<(u8, u8)>,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Value,
    Input,
    Output,
    Parameter { slot: u32, instance: u32 },
    State(String),
    Decay,
    RuleState,
    Mechanism(Slot),
    Buffer,
    Objective,
    Metric,
}
/// The contract of one mechanism slot. The kind (attention, memory, SSM)
/// names the part and says nothing about its information flow. The class is
/// the ceiling that a replacement must keep.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Slot {
    pub kind: String,
    pub class: crate::InfoFlow,
    /// Only for an autoregressive part. Part of this use's contract, never
    /// of an ordered identity.
    pub writing: Option<Writing>,
}
/// The axis over which an autoregressive part writes its output, named at an
/// operand port of the slot. Backward means from the last position to the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Writing {
    pub port: usize,
    pub axis: usize,
    pub backward: bool,
}
impl Role {
    pub fn mechanism(kind: impl Into<String>, class: crate::InfoFlow) -> Self {
        Self::Mechanism(Slot {
            kind: kind.into(),
            class,
            writing: None,
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Op {
    pub def: Definition,
    pub ty: Type,
    pub words: [u32; 2],
    pub role: Role,
    pub interaction: crate::Interaction,
    pub control: Option<crate::Control>,
    pub opaque: Option<crate::Opaque>,
    /// External operations use their meaning in place of a local slot.
    pub external: bool,
}
impl Op {
    pub fn new(def: Definition, ty: Type, words: [u32; 2]) -> Self {
        Self {
            external: def.external_outputs.is_some(),
            def,
            ty,
            words,
            role: Role::Value,
            interaction: crate::Interaction::FirstOrder,
            control: None,
            opaque: None,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Op(Box<Op>),
    Region(Vec<Type>),
}
impl Kind {
    /// This kind without the class and the writing axis of a slot. Those two
    /// bind the use of the slot, and no digest may depend on them.
    pub fn meaning(&self) -> Self {
        let mut kind = self.clone();
        if let Self::Op(op) = &mut kind
            && let Role::Mechanism(slot) = &mut op.role
        {
            slot.class = crate::InfoFlow::DerivedFromRegions;
            slot.writing = None;
        }
        kind
    }
}

/// How deep regions may run one another. A region that the root runs has level
/// one. The frozen limit holds for the registry and for the reference, which
/// runs a region inside the call that names it.
pub const MAX_REGION_DEPTH: usize = 64;

/// Links name positions in the builder, including separate occurrences of
/// structurally equal expressions. Child regions precede ordinary operands.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Row {
    pub kind: Kind,
    pub links: Vec<usize>,
    pub regions: usize,
    pub derivative: Option<[u8; 32]>,
}
impl Row {
    fn within_depth(&self) -> bool {
        match &self.kind {
            Kind::Region(ts) => ts.iter().all(|t| t.depth_check().is_ok()),
            Kind::Op(op) => {
                op.ty.depth_check().is_ok()
                    && op
                        .opaque
                        .as_ref()
                        .is_none_or(|o| o.inputs.iter().all(|t| t.depth_check().is_ok()))
                    && !matches!(&op.control,Some(crate::Control::Scan{steps,..}) if steps.depth_check(1).is_err())
            }
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AirBuilder {
    pub(crate) rows: Vec<Row>,
    /// The rows with a type of too many levels, without their types. The last
    /// numbers stand for them, the first one for `usize::MAX`.
    pub(crate) deep: Vec<Row>,
}
/// What a builder holds for one of its roots. A row has its place, a deep one
/// comes after all others.
struct Share {
    /// The rows of this design, also the unread ones and all that these read.
    counts: Vec<bool>,
    /// The operations of these that the root does not read.
    unread: Vec<usize>,
    /// Those that no other root reads either.
    unused: Vec<usize>,
    /// The rows that read a row of the root, and these rows.
    reads: Vec<bool>,
    /// No other root is in the builder.
    alone: bool,
}
/// A design without its unread rows, and what these say.
struct Split {
    graph: AirBuilder,
    /// The unread rows that belong to this design.
    unread: Vec<usize>,
    /// A mistake that holds only if some other rows belong to it too. It is the
    /// first one to name if the design is refused anyway.
    doubt: Option<Error>,
    /// The mistake of the unread rows, named after all others.
    apart: Result<(), Error>,
}
impl AirBuilder {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push(&mut self, row: Row) -> usize {
        if !row.within_depth() {
            let kind = match row.kind {
                Kind::Region(ts) => {
                    ts.into_iter().for_each(Type::discard);
                    Kind::Region(vec![])
                }
                Kind::Op(mut op) => {
                    std::mem::replace(&mut op.ty, Type::Tuple(vec![])).discard();
                    if let Some(o) = op.opaque.take() {
                        o.inputs.into_iter().for_each(Type::discard)
                    }
                    if let Some(crate::Control::Scan { steps, .. }) = op.control.take() {
                        Type::f32([steps]).discard()
                    }
                    Kind::Op(op)
                }
            };
            self.deep.push(Row { kind, ..row });
            return usize::MAX - (self.deep.len() - 1);
        }
        let i = self.rows.len();
        self.rows.push(row);
        i
    }
    pub fn op(&mut self, op: Op, args: &[usize]) -> usize {
        self.apply(op, &[], args)
    }
    pub fn apply(&mut self, op: Op, regions: &[usize], args: &[usize]) -> usize {
        self.push(Row {
            kind: Kind::Op(Box::new(op)),
            links: [regions, args].concat(),
            regions: regions.len(),
            derivative: None,
        })
    }
    pub fn region(&mut self, params: &[Type], yields: &[usize]) -> usize {
        let row = |params| Row {
            kind: Kind::Region(params),
            links: yields.to_vec(),
            regions: 0,
            derivative: None,
        };
        if params.iter().any(|t| t.depth_check().is_err()) {
            self.deep.push(row(vec![]));
            return usize::MAX - (self.deep.len() - 1);
        }
        self.push(row(params.to_vec()))
    }
    pub fn bind(&mut self, at: usize, rule: [u8; 32]) -> Result<(), Error> {
        let row = self
            .rows
            .get_mut(at)
            .ok_or(Error::Invalid("select an existing occurrence"))?;
        if !matches!(row.kind, Kind::Op(_)) || row.derivative.is_some() {
            return Err(Error::Invalid("bind an unassigned operation occurrence"));
        }
        row.derivative = Some(rule);
        Ok(())
    }
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub(crate) fn depth_check(&self, root: usize) -> Result<(), Error> {
        self.depth_of(&self.share(root))
    }
    fn depth_of(&self, share: &Share) -> Result<(), Error> {
        if share.counts[self.rows.len()..].contains(&true) {
            return Err(Error::Limit);
        }
        Ok(())
    }
    fn place(&self, link: usize) -> Option<usize> {
        let deep = usize::MAX - link;
        if link < self.rows.len() {
            Some(link)
        } else {
            (deep < self.deep.len()).then(|| self.rows.len() + deep)
        }
    }
    /// Lines 3400, 3401, 3409. A row that another root reads is not unused, and
    /// neither is what only that design leaves unread. It has its own answer.
    /// An unread row that reads no design counts for each of them.
    fn share(&self, root: usize) -> Share {
        let rows: Vec<_> = self.rows.iter().chain(&self.deep).collect();
        let places = |links: &[usize]| -> Vec<usize> {
            links.iter().filter_map(|&l| self.place(l)).collect()
        };
        let links: Vec<_> = rows.iter().map(|row| places(&row.links)).collect();
        let mut readers = vec![vec![]; rows.len()];
        let mut other = vec![true; rows.len()];
        for (i, row) in rows.iter().enumerate() {
            links[i].iter().for_each(|&j| readers[j].push(i));
            other[i] &= matches!(row.kind, Kind::Region(_));
            for j in places(&row.links[..row.regions.min(row.links.len())]) {
                other[j] = false
            }
        }
        let all = |starts: &dyn Fn(usize) -> bool, next: &[Vec<usize>]| {
            let mut found: Vec<_> = (0..rows.len()).map(starts).collect();
            let mut todo: Vec<_> = (0..rows.len()).filter(|&i| found[i]).collect();
            while let Some(i) = todo.pop() {
                for &j in &next[i] {
                    if !std::mem::replace(&mut found[j], true) {
                        todo.push(j)
                    }
                }
            }
            found
        };
        let root = self.place(root);
        root.into_iter().for_each(|i| other[i] = false);
        let live = all(&|i| Some(i) == root, &links);
        let others = all(&|i| other[i], &links);
        let reads = all(&|i| live[i], &readers);
        let theirs = all(&|i| others[i], &readers);
        // The unread rows with links between them belong to the designs that one of them
        // reads.
        let unread = |i: &usize| !(live[*i] || others[*i]);
        let unread: Vec<_> = (0..rows.len()).filter(unread).collect();
        let mut group: Vec<_> = (0..rows.len()).collect();
        for &i in &unread {
            let links = links[i].iter().filter(|&&j| !(live[j] || others[j]));
            links.for_each(|&j| join(&mut group, i, j))
        }
        let (mut near, mut far) = (reads.clone(), theirs.clone());
        for &i in &unread {
            let first = first(&mut group, i);
            near[first] |= reads[i];
            far[first] |= theirs[i]
        }
        let mut away = vec![false; rows.len()];
        for &i in &unread {
            let first = first(&mut group, i);
            away[i] = far[first] && !near[first]
        }
        // An unread row of another design, and what it reads.
        let theirs = all(&|i| away[i] || theirs[i] && !reads[i], &links);
        let counts = all(&|i| live[i] || !(theirs[i] || others[i]), &links);
        let op = |&i: &usize| matches!(rows[i].kind, Kind::Op(_));
        let unread = |&i: &usize| counts[i] && !live[i];
        let unread: Vec<_> = (0..self.rows.len()).filter(unread).filter(op).collect();
        let unused = unread.iter().copied().filter(|&i| !others[i]).collect();
        let alone = !other.contains(&true);
        Share {
            counts,
            unread,
            unused,
            reads,
            alone,
        }
    }
    // Iterative postorder. Never use allocation order as semantic order. The
    // rules on a design come with `checked`.
    pub(crate) fn project(&self, root: usize) -> Result<Self, Error> {
        Ok(self.split(root)?.graph)
    }
    /// The projection after every check, the rule on the slots last. The
    /// projection is all that a sealed design has, so it has to pass alone, with
    /// the check that meets it again when it is opened. Unread rows can only
    /// refuse it.
    pub(crate) fn checked(&self, root: usize) -> Result<Self, Error> {
        self.checked_with(root, |_| Ok(()))
    }
    /// The same with one more rule on the projection, just before the slots.
    fn checked_with(
        &self,
        root: usize,
        rule: impl FnOnce(&Self) -> Result<(), Error>,
    ) -> Result<Self, Error> {
        let Split {
            graph,
            unread,
            doubt,
            apart,
        } = self.split(root)?;
        let named = |e| doubt.clone().unwrap_or(e);
        graph.check_rows().map_err(named)?;
        rule(&graph)?;
        graph.check_slots().map_err(named)?;
        // The slots of the unread rows, and the design with them. If it is refused,
        // the slots have the first word.
        let slots = self.check_unread(vec![root], unread).err();
        let rest = graph.check_lengths().and(apart);
        rest.map_err(|e| named(slots.unwrap_or(e))).map(|()| graph)
    }
    fn split(&self, root: usize) -> Result<Split, Error> {
        let share = self.share(root);
        self.depth_of(&share)?;
        let mut rows = self.rows.iter().zip(&share.counts);
        if rows.any(|(row, &counts)| {
            matches!(&row.kind, Kind::Op(op) if counts && op.interaction != crate::Interaction::FirstOrder)
        }) {
            return Err(Error::UnsupportedInteraction);
        }
        let (graph, _) = self.reachable(vec![root])?;
        let unused = share.unused;
        if unused.is_empty() {
            return Ok(Split {
                graph,
                unread: unused,
                doubt: None,
                apart: Ok(()),
            });
        }
        let number = |d: &Dim| matches!(d.extent(&Default::default()), Ok(Some(1..)));
        let fault = self.droppable(&unused, &number).err();
        // Lines 3400, 3401. No rule below has an answer for rows with a wrong link.
        if let Err(e) = self.reachable(share.unread.clone()) {
            return Err(fault.unwrap_or(e));
        }
        let parts = self.connected(&unused);
        let reads = |part: &Vec<usize>| part.iter().any(|&i| share.reads[i]);
        let (own, loose): (Vec<_>, Vec<_>) = parts.into_iter().partition(reads);
        // Lines 3351, 3401. The unread rows that read a design have its lengths, so
        // their sizes are checked as those of an output. A part that reads no design
        // is a graph alone. It gives nothing to a design or to another part.
        let own = own.concat();
        if fault.is_some() {
            // Lines 3351, 3409. The lengths that each of these graphs allows may say that no
            // size is zero where a number does not.
            let droppable = |rows: &[usize], graph: Self| {
                let graph = Plain::new(&graph);
                let lengths = Declared::new(&graph);
                self.droppable(rows, &|d| lengths.never_zero(d))
            };
            droppable(&own, self.with_unread(root, &own)?)?;
            for part in &loose {
                droppable(part, self.unread_rows(part)?)?
            }
        }
        // Lines 3401, 3409. Only a well-formed row may be dropped, so the unused
        // rows meet the rules of a graph too, with the regions they name. A
        // region that no operation names is another root and has its own check.
        let checked = self.unread_rows(&share.unread)?.check_rows();
        let mut apart = loose
            .iter()
            .try_for_each(|part| self.unread_rows(part)?.check_graph());
        if !own.is_empty() {
            apart = self.with_unread(root, &own)?.check_graph().and(apart)
        }
        if share.alone && !loose.is_empty() {
            // Such a part reads the slots of the only design there is, and two of
            // them do not contradict each other.
            let loose = loose.concat();
            let base = [&[root], &own[..]].concat();
            apart = apart
                .and_then(|()| self.unread_rows(&loose)?.check_rows())
                .and_then(|()| self.check_unread(base, loose))
        }
        // This says less about the rows, as it does not know the design. It is the
        // first mistake to name if there is one.
        let doubt = checked.err();
        if let (Some(e), Err(_)) = (&doubt, &apart) {
            return Err(e.clone());
        }
        let own = |&i: &usize| share.alone || share.reads[i];
        Ok(Split {
            graph,
            unread: unused.into_iter().filter(own).collect(),
            doubt,
            apart,
        })
    }
    /// A graph of these rows and what they read.
    fn unread_rows(&self, rows: &[usize]) -> Result<Self, Error> {
        let (mut graph, _) = self.reachable(rows.to_vec())?;
        graph.region(&[], &[]);
        Ok(graph)
    }
    /// The design with these rows and what they read. They stay unread: such a row may
    /// also stand in a region that the design runs, where the root cannot return it.
    fn with_unread(&self, root: usize, rows: &[usize]) -> Result<Self, Error> {
        let (params, yields) = match &self.rows[root].kind {
            Kind::Op(_) => (&[][..], vec![root]),
            Kind::Region(params) => (&params[..], self.rows[root].links.clone()),
        };
        let (mut graph, places) = self.reachable([rows, &yields].concat())?;
        let yields: Vec<_> = yields.iter().filter_map(|&i| places[i]).collect();
        graph.region(params, &yields);
        Ok(graph)
    }
    /// These rows in groups that have no link between them, also through others.
    /// Every link names a row.
    fn connected(&self, rows: &[usize]) -> Vec<Vec<usize>> {
        let mut group: Vec<_> = (0..self.rows.len()).collect();
        let mut todo = rows.to_vec();
        let mut seen = std::collections::HashSet::new();
        while let Some(i) = todo.pop() {
            if seen.insert(i) {
                for &j in &self.rows[i].links {
                    join(&mut group, i, j);
                    todo.push(j)
                }
            }
        }
        let mut groups = std::collections::BTreeMap::<_, Vec<_>>::new();
        for &i in rows {
            groups.entry(first(&mut group, i)).or_default().push(i)
        }
        groups.into_values().collect()
    }
    /// Copy these rows and everything they read. Also say where each row went.
    pub(crate) fn reachable(
        &self,
        starts: Vec<usize>,
    ) -> Result<(Self, Vec<Option<usize>>), Error> {
        let mut state = vec![None; self.rows.len()];
        let mut stack: Vec<_> = starts.into_iter().rev().map(|i| (i, 0)).collect();
        let mut out = Self::new();
        // The levels of regions that each row in `out` runs.
        let mut levels: Vec<usize> = vec![];
        while let Some((i, next)) = stack.pop() {
            let row = self
                .rows
                .get(i)
                .ok_or(Error::Invalid("replace a dangling link"))?;
            if next == 0 {
                match state[i] {
                    Some(usize::MAX) => {
                        return Err(Error::Invalid(
                            "use explicit carry and delay instead of a cycle",
                        ));
                    }
                    Some(_) => continue,
                    None => state[i] = Some(usize::MAX),
                }
                if row.regions > row.links.len() {
                    return Err(Error::Invalid("supply all child regions"));
                }
            }
            if let Some(&child) = row.links.get(next) {
                stack.push((i, next + 1));
                stack.push((child, 0));
            } else {
                let mut copy = row.clone();
                for v in &mut copy.links {
                    *v = state[*v].expect("visited child")
                }
                let below = |(at, &v): (usize, &usize)| levels[v] + usize::from(at < row.regions);
                let level = copy.links.iter().enumerate().map(below).max().unwrap_or(0);
                if level > MAX_REGION_DEPTH {
                    return Err(Error::RegionDepth);
                }
                levels.push(level);
                state[i] = Some(out.push(copy));
            }
        }
        Ok((out, state))
    }

    /// Line 3409. Whether these unread rows may be dropped. What such a row runs is an
    /// occurrence of its own, also in a region that an operation in use names too. A region is
    /// closed, so this never comes to a row outside of it. A size is not zero only if `some`
    /// says so.
    fn droppable(&self, rows: &[usize], some: &dyn Fn(&Dim) -> bool) -> Result<(), Error> {
        let check = |row: &Row| match &row.kind {
            Kind::Op(op) => {
                let rule = crate::registry::entry(&op.def.name, op.def.version.into());
                self.check_unused(row, op, rule, some)
            }
            Kind::Region(_) => Ok(()),
        };
        rows.iter().try_for_each(|&i| check(&self.rows[i]))?;
        let regions = |i: usize| self.rows[i].links.iter().take(self.rows[i].regions);
        let mut run: Vec<_> = rows.iter().copied().flat_map(regions).collect();
        let mut seen = std::collections::HashSet::new();
        while let Some(&i) = run.pop() {
            if let Some(row) = self.rows.get(i)
                && seen.insert(i)
            {
                check(row)?;
                run.extend(&row.links)
            }
        }
        Ok(())
    }

    // Lines 3409, 3504, 3510. Refuse an unbound fault at projection time
    // without changing the effect or sequencing of an operation in use.
    fn check_unused(
        &self,
        row: &Row,
        op: &Op,
        rule: Option<&crate::registry::Entry>,
        some: &dyn Fn(&Dim) -> bool,
    ) -> Result<(), Error> {
        let source = row
            .links
            .get(row.regions)
            .and_then(|&i| self.rows.get(i))
            .and_then(|r| match &r.kind {
                Kind::Op(input) => Some(&input.ty),
                Kind::Region(_) => None,
            });
        if matches!(op.def.name.as_str(), "state_in" | "state_out")
            || self.must_sequence(row, op)
            || rule.is_some_and(|r| r.can_fail(op, source, some))
        {
            return Err(Error::Invalid(crate::pruning::MANDATORY));
        }
        Ok(())
    }
}

/// The number that stands for the group of this one.
pub(crate) fn first(groups: &mut [usize], mut i: usize) -> usize {
    while groups[i] != i {
        groups[i] = groups[groups[i]];
        i = groups[i]
    }
    i
}
pub(crate) fn join(groups: &mut [usize], a: usize, b: usize) {
    let (a, b) = (first(groups, a), first(groups, b));
    groups[a.max(b)] = a.min(b)
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Key {
    kind: Kind,
    regions: usize,
    classes: Vec<u32>,
    // Non-shareable occurrences have an owner and position.
    distinct: Option<(RootId, usize)>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Site {
    class: u32,
    body: Arc<Key>,
    links: Vec<usize>,
    derivative: Option<[u8; 32]>,
}

#[derive(Clone, Debug)]
pub struct Reader(Arc<[Site]>, Arc<Charge>);
impl PartialEq for Reader {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl Eq for Reader {}
impl Reader {
    pub fn class(&self, at: usize) -> Option<u32> {
        self.0.get(at).map(|s| s.class)
    }
    pub fn derivative(&self, at: usize) -> Option<[u8; 32]> {
        self.0.get(at)?.derivative
    }
    pub fn unique_site(&self, class: u32) -> Result<usize, Error> {
        let mut sites = self.0.iter().enumerate().filter(|(_, s)| s.class == class);
        let (i, _) = sites.next().ok_or(Error::Invalid("unknown local class"))?;
        if sites.next().is_some() {
            return Err(Error::Invalid(
                "select an occurrence, this class has multiple sites",
            ));
        }
        Ok(i)
    }
    pub(crate) fn bytes(&self) -> usize {
        self.1.bytes
    }
    pub(crate) fn graph(&self) -> AirBuilder {
        AirBuilder {
            deep: vec![],
            rows: self
                .0
                .iter()
                .map(|s| Row {
                    kind: s.body.kind.clone(),
                    regions: s.body.regions,
                    links: s.links.clone(),
                    derivative: s.derivative,
                })
                .collect(),
        }
    }
}

pub type EditError = Error;
#[derive(Default)]
pub struct Arena {
    bindings: BTreeMap<(String, u16), (Definition, Charge)>,
    classes: HashMap<Arc<Key>, (u32, usize)>,
    pub(crate) roots: BTreeMap<RootId, Reader>,
    next_root: u32,
    next_class: u32,
    pub(crate) memory: Memory,
}
impl Arena {
    pub fn with_limit(bytes: usize) -> Self {
        Self {
            memory: Memory::new(bytes),
            ..Self::default()
        }
    }
    pub fn binding_bytes(&self) -> usize {
        self.bindings.values().map(|(_, c)| c.bytes).sum()
    }
    pub fn node_count(&self) -> usize {
        self.classes.len()
    }
    pub fn read(&self, id: RootId) -> Result<Reader, Error> {
        self.roots
            .get(&id)
            .cloned()
            .ok_or(Error::Invalid("select an existing root"))
    }
    pub fn intern(&mut self, b: &AirBuilder, root: usize) -> Result<RootId, Error> {
        let _work = self.reserve(scratch(b.footprint()))?;
        let projected = b.checked(root)?;
        // The same name and version can arrive in a different root. Check
        // before interning, even when the ordered digest is already known.
        let incoming: HashMap<_, _> = projected
            .rows
            .iter()
            .filter_map(|r| match &r.kind {
                Kind::Op(op) => Some(((&op.def.name, op.def.version), &op.def)),
                Kind::Region(_) => None,
            })
            .collect();
        let mut additions = Vec::new();
        for ((name, version), candidate) in incoming {
            let key = (name.clone(), version);
            if let Some((original, _)) = self.bindings.get(&key) {
                candidate.check_reuse(Some(original))?;
            } else {
                let size = crate::memory::definition(candidate)
                    .saturating_add(name.len())
                    .saturating_add(2 * size_of::<((String, u16), Charge)>());
                additions.push((key, (candidate.clone(), self.reserve(size)?)));
            }
        }
        let id = RootId::from_raw(self.next_root);
        let next = self.next_root.checked_add(1).ok_or(Error::Limit)?;
        let charge = self.reserve(projected.footprint())?;
        if (self.next_class as usize).saturating_add(projected.rows.len()) > u32::MAX as usize {
            return Err(Error::Limit);
        }
        // Publish only after all fallible checks. These locks outlive
        // every retired segment, even after the last reader releases it.
        self.bindings.extend(additions);
        let mut sites: Vec<Site> = Vec::new();
        let distinct: Vec<_> = projected
            .rows
            .iter()
            .map(|row| match &row.kind {
                Kind::Op(op) => projected.must_sequence(row, op) || op.def.effect == "explicit-key",
                Kind::Region(_) => false,
            })
            .collect();
        for (i, row) in projected.rows.into_iter().enumerate() {
            let key = Key {
                kind: row.kind,
                regions: row.regions,
                classes: row.links.iter().map(|&l| sites[l].class).collect(),
                distinct: distinct[i].then_some((id, i)),
            };
            let (body, class) = match self.classes.get_key_value(&key) {
                Some((body, &(c, _))) => {
                    let body = body.clone();
                    self.classes.get_mut(&body).unwrap().1 += 1;
                    (body, c)
                }
                None => {
                    let class = self.next_class;
                    self.next_class += 1;
                    let body = Arc::new(key);
                    self.classes.insert(body.clone(), (class, 1));
                    (body, class)
                }
            };
            sites.push(Site {
                class,
                body,
                links: row.links,
                derivative: row.derivative,
            });
        }
        self.roots
            .insert(id, Reader(sites.into(), Arc::new(charge)));
        self.next_root = next;
        Ok(id)
    }

    pub(crate) fn retire(&mut self, id: RootId) {
        let root = self.roots.remove(&id).expect("root checked before seal");
        for site in root.0.iter() {
            let entry = self.classes.get_mut(&site.body).unwrap();
            entry.1 -= 1;
            if entry.1 == 0 {
                self.classes.remove(&site.body);
            }
        }
        self.classes.shrink_to_fit();
        self.clear_cache();
    }

    /// Copy the selected path only. A second use of a shared node keeps its
    /// old links, and the original reader is immutable throughout the edit.
    pub fn replace(
        &mut self,
        root: RootId,
        path: &[usize],
        new: (&AirBuilder, usize),
    ) -> Result<RootId, EditError> {
        new.0.depth_check(new.1)?;
        let source = self.read(root)?;
        // Reserve both boundary and validation workspaces before copying.
        let bytes = source.bytes().saturating_add(new.0.footprint());
        let _work = self.reserve(scratch(bytes).saturating_add(bytes.saturating_mul(2)))?;
        let old = source.graph();
        let mut at = old.rows.len() - 1;
        let mut parents = Vec::new();
        for &edge in path {
            parents.push((at, edge));
            at = *old.rows[at]
                .links
                .get(edge)
                .ok_or(Error::Invalid("edit path runs past a port"))?;
        }
        // Only for the order of the messages. The finished design has the same
        // rows and meets the same rules again, but it may give an unread row a
        // length that the replacement alone does not have.
        let first = new.0.split(new.1).err();
        // The finished design: every row of the replacement, also the unread
        // ones, then the rows that stay. What the edit takes away is not there.
        let mut design = new.0.clone();
        let offset = design.rows.len();
        at = new.1;
        let nowhere = usize::MAX - design.deep.len();
        let rows = design.rows.iter_mut().chain(&mut design.deep);
        let links = rows.flat_map(|r| &mut r.links).chain([&mut at]);
        for l in links.filter(|l| (offset..nowhere).contains(*l)) {
            *l = nowhere // it has no row, so it may not find an old one
        }
        let beside = |&(p, e): &(usize, usize)| {
            let links = old.rows[p].links.iter().enumerate();
            links.filter(move |&(i, _)| i != e).map(|(_, &l)| l)
        };
        let (kept, places) = old.reachable(parents.iter().flat_map(beside).collect())?;
        for mut r in kept.rows {
            r.links.iter_mut().for_each(|l| *l += offset);
            design.push(r);
        }
        for (p, e) in parents.into_iter().rev() {
            let mut r = old.rows[p].clone();
            for (i, l) in r.links.iter_mut().enumerate() {
                *l = if i == e {
                    at
                } else {
                    offset + places[*l].expect("copied above")
                }
            }
            at = design.push(r);
        }
        // It is a design like any other. An edit also keeps its boundary.
        let edited = design.checked_with(at, |edited| old.check_edit(path, edited));
        // A finished design that only breaks its boundary does not have this mistake.
        let edited = edited.map_err(|e| match first {
            Some(first) if design.checked(at).is_err() => first,
            _ => e,
        })?;
        self.intern(&edited, edited.rows.len() - 1)
    }
}

/// Borrowed occurrence view. Links index the same immutable snapshot.
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub kind: &'a Kind,
    pub children: &'a [usize],
    pub operands: &'a [usize],
    pub derivative: Option<MeaningDigest>,
}
impl Reader {
    pub fn views(&self) -> impl ExactSizeIterator<Item = View<'_>> {
        self.0.iter().map(|s| {
            let (children, operands) = s.links.split_at(s.body.regions);
            View {
                kind: &s.body.kind,
                children,
                operands,
                derivative: s.derivative.map(MeaningDigest::from_bytes),
            }
        })
    }

    /// Deterministic diagnostic text. Numbering follows reachable ordered
    /// occurrences, independent of local class numbers and insertion order.
    /// Never hash this human-readable form as a graph identity.
    pub fn text(&self) -> String {
        use std::fmt::Write;
        let mut text = String::from("air text 1\n");
        for (i, site) in self.views().enumerate() {
            write!(text, "%{i} = ").unwrap();
            match site.kind {
                Kind::Region(params) => write!(text, "region {params:?} yield").unwrap(),
                Kind::Op(op) => {
                    let d = &op.def;
                    write!(
                        text,
                        "{:?}@{} meaning={} {:?} {:?} 0x{:08x} 0x{:08x} {:?} {:?}",
                        d.name,
                        d.version,
                        d.meaning(),
                        op.ty,
                        op.role,
                        op.words[0],
                        op.words[1],
                        d.numerics,
                        d.commutative_operands
                    )
                    .unwrap();
                    if op.external {
                        text.push_str(" external")
                    }
                    if let Some(c) = &op.control {
                        write!(text, " {c:?}").unwrap()
                    }
                    if let Some(o) = &op.opaque {
                        write!(text, " opaque {:?}", o.inputs).unwrap()
                    }
                    if !site.children.is_empty() {
                        write!(text, " regions={:?}", site.children).unwrap()
                    }
                }
            }
            write!(text, " (").unwrap();
            for (port, n) in site.operands.iter().enumerate() {
                if port != 0 {
                    text.push_str(", ")
                }
                write!(text, "%{n}").unwrap();
            }
            text.push(')');
            if let Some(rule) = site.derivative {
                write!(text, " derivative={rule}").unwrap()
            }
            text.push('\n')
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DType,
        registry::{Entry, entry},
    };

    #[test]
    fn checked_add_depends_on_the_entry_and_element_type() {
        let mut rule = entry("add", 1).unwrap().clone();
        for (requested, integer) in [(DType::I32, true), (DType::U8, true), (DType::F32, false)] {
            let ty = Type::Scalar(crate::Precision {
                requested,
                floor: None,
                unit: None,
            });
            let mut graph = AirBuilder::new();
            let x = graph.op(Op::builtin("input", ty.clone(), 0), &[]);
            let op = Op::new(rule.definition.clone(), ty, [0; 2]);
            let y = graph.op(op.clone(), &[x, x]);
            let check =
                |entry: &Entry| graph.check_unused(&graph.rows()[y], &op, Some(entry), &|_| false);
            rule.errors = "[]";
            assert_eq!(check(&rule), Ok(()));
            rule.errors = r#"["IntegerOverflow"]"#;
            let expected = if integer {
                Err(Error::Invalid(crate::pruning::MANDATORY))
            } else {
                Ok(())
            };
            assert_eq!(check(&rule), expected);
        }
    }
}
