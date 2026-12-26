//! Substitution contracts for validated, projected graphs. Only explicit
//! identities bind across an edit. Each holds a set of compatible schemas,
//! independent of operand order, sharing and invocation counts.
use crate::lengths::{Answer, Need};
use crate::validate::{Between, Domain, Links, Part, Plain};
use crate::*;
use std::collections::{HashMap, HashSet};

impl InfoFlow {
    fn level(self) -> u8 {
        match self {
            Self::Tokenwise | Self::DerivedFromRegions => 0,
            Self::CausalMix | Self::ScanState => 1,
            Self::Global | Self::Opaque => 2,
            Self::Stochastic => 3,
        }
    }
}

const BOUNDARY: Error = Error::Invalid("match the replacement port type and role");
const FLOW: Error = Error::Invalid("keep information flow within the site's class");
const CHANNELS: Error = Error::Invalid("use only effect channels available at the site");

const UNDECLARED: Error =
    Error::Invalid("declare the information-flow class of the mechanism slot");
const AUTOREGRESSIVE: Error =
    Error::Invalid("keep an autoregressive slot tokenwise, causal-mix or scan/state");

/// The ceiling of a slot comes from its declared class alone. A writing axis
/// makes the slot autoregressive, and no declared class widens that.
fn declared(role: &Role) -> Result<Option<u8>, Error> {
    match role {
        Role::Mechanism(Slot {
            class: InfoFlow::DerivedFromRegions,
            ..
        }) => Err(UNDECLARED),
        Role::Mechanism(slot)
            if slot.writing.is_some() && slot.class.level() > InfoFlow::ScanState.level() =>
        {
            Err(AUTOREGRESSIVE)
        }
        Role::Mechanism(slot) => Ok(Some(slot.class.level())),
        _ => Ok(None),
    }
}

#[derive(Debug, Hash, PartialEq, Eq)]
enum Channel<'a> {
    Visible(&'a str),
    Fault,
    Rng,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Port<'a> {
    Call(u32),
    Slot(&'a Slot, u32),
    Source(u32),
    State(&'a str, bool),
    Named(&'a Role),
}

impl Op {
    pub(crate) fn writing(&self) -> Option<&Writing> {
        match &self.role {
            Role::Mechanism(slot) => slot.writing.as_ref(),
            _ => None,
        }
    }

    // Param annotations belong to a call signature, never to the local
    // expression boundary of a control arm.
    fn boundary_role(&self) -> &Role {
        if self.def.name == "param" && self.role == Role::Input {
            &Role::Value
        } else {
            &self.role
        }
    }

    // A named parameter may be produced by a call or an external input.
    // Keep the producer's own contract independent of its result's name.
    fn ports(&self) -> impl Iterator<Item = Port<'_>> {
        let kind = self.def.name.as_str();
        let producer = match kind {
            "input" => Some(Port::Source(self.words[0])),
            "call" if !matches!(self.role, Role::Mechanism(_)) => Some(Port::Call(self.words[1])),
            _ => None,
        };
        let binding = match (&self.role, kind) {
            (Role::Mechanism(slot), _) => Some(Port::Slot(slot, self.words[1])),
            (Role::State(name), "state_in" | "state_out") => {
                Some(Port::State(name, kind == "state_out"))
            }
            (Role::Value | Role::State(_), _) | (Role::Input, "param" | "input") => None,
            (role, _) => Some(Port::Named(role)),
        };
        producer.into_iter().chain(binding)
    }
}

// Keep actual types as well as region signatures. For example, changing
// a scan axis can change its item type without changing its data input.
struct Schema<'a> {
    result: &'a Type,
    inputs: Vec<&'a Type>,
    regions: Vec<(&'a [Type], Vec<&'a Type>)>,
    roles: HashSet<(u32, &'a Role)>,
    state: Option<&'a Control>,
}

impl<'a> Schema<'a> {
    /// All types of the port, in one order.
    fn types(&self) -> Vec<&'a Type> {
        let regions = self.regions.iter();
        let regions = regions.flat_map(|(p, r)| p.iter().chain(r.iter().copied()));
        let inputs = self.inputs.iter().copied();
        [self.result]
            .into_iter()
            .chain(inputs)
            .chain(regions)
            .collect()
    }
    fn same(&self, other: &Self, same: &Same) -> Answer {
        if self.roles != other.roles
            || self.state != other.state
            || self.regions.len() != other.regions.len()
        {
            return Answer::No;
        }
        let result = same(self.result, other.result);
        let (a, b) = (self.inputs.iter().copied(), other.inputs.iter().copied());
        let inputs = ports::same_by(a, b, &same);
        let regions = self.regions.iter().zip(&other.regions);
        let regions = regions.flat_map(|((p, r), (q, s))| {
            let results = ports::same_by(r.iter().copied(), s.iter().copied(), &same);
            [ports::same_by(*p, *q, &same), results]
        });
        Answer::all([result, inputs].into_iter().chain(regions))
    }
}

/// How the types on the two sides of an edit are compared.
type Same<'s> = dyn Fn(&Type, &Type) -> Answer + 's;
type Bindings<'a> = HashMap<Port<'a>, Vec<usize>>;

#[derive(Default)]
struct Site<'a> {
    channels: HashSet<Channel<'a>>,
    ports: Bindings<'a>,
}

struct Facts {
    level: u8,
    fault: bool,
}

impl AirBuilder {
    // Projection orders every dependency before its user. Arguments are
    // evaluated by the caller and contribute to its flow, never to a
    // mechanism's allowance. Its implementation includes the primitive
    // itself and the regions that implement it.
    fn facts(&self) -> Result<Vec<Facts>, Error> {
        let mut facts: Vec<Facts> = Vec::with_capacity(self.rows.len());
        for row in &self.rows {
            let (children, args) = row.links.split_at(row.regions);
            let level = |links: &[usize]| links.iter().map(|&j| facts[j].level).max().unwrap_or(0);
            let mut f = Facts {
                level: level(args),
                fault: row.links.iter().any(|&j| facts[j].fault),
            };
            if let Kind::Op(op) = &row.kind {
                let implementation = op.info_flow().level().max(level(children));
                let class = declared(&op.role)?.unwrap_or(implementation);
                if implementation > class {
                    return Err(FLOW);
                }
                f.level = f.level.max(class);
                f.fault |= op.def.effect.split(',').any(|s| s.trim() == "may-fail")
                    || op.def.name == "while" && self.must_sequence(row, op);
            }
            facts.push(f);
        }
        Ok(facts)
    }

    pub(crate) fn check_classes(&self) -> Result<(), Error> {
        self.facts()?;
        self.check_writing()
    }

    // A formal is identified by its argument number within its own call.
    // Missing uses denote the default role. Do not follow child regions:
    // a conditional or scan introduces its own unrelated formals.
    fn formal_roles(&self, region: usize) -> HashSet<(u32, &Role)> {
        let mut roles = HashSet::new();
        let mut seen = HashSet::new();
        let mut todo = vec![region];
        while let Some(i) = todo.pop() {
            if !seen.insert(i) {
                continue;
            }
            let row = &self.rows[i];
            if let Kind::Op(op) = &row.kind
                && op.def.name == "param"
                && op.role != Role::Value
            {
                roles.insert((op.words[0], &op.role));
            }
            todo.extend_from_slice(&row.links[row.regions..]);
        }
        roles
    }

    fn schema(&self, key: Port<'_>, i: usize) -> Result<Schema<'_>, Error> {
        let row = &self.rows[i];
        let Kind::Op(op) = &row.kind else {
            return Err(Error::Binding);
        };
        let (children, args) = row.links.split_at(row.regions);
        let mut schema = Schema {
            result: &op.ty,
            inputs: vec![],
            regions: vec![],
            roles: HashSet::new(),
            state: None,
        };
        match key {
            Port::State(..) => schema.state = op.control.as_ref(),
            Port::Slot(..) | Port::Call(_) => {
                for &arg in args {
                    schema.inputs.push(self.value_type(arg)?);
                }
                for &r in children {
                    schema.regions.push(self.signature(r)?);
                }
                if op.def.name == "call" {
                    schema.roles = self.formal_roles(children[0]);
                }
            }
            _ => (),
        }
        Ok(schema)
    }

    // Walk each reachable row once, including through anonymous controls
    // and removable wrappers. Removing a wrapper cannot hide a lost slot.
    fn site(&self, mut todo: Vec<usize>, facts: &[Facts]) -> Site<'_> {
        let mut site = Site::default();
        let mut seen = HashSet::new();
        while let Some(i) = todo.pop() {
            if !seen.insert(i) {
                continue;
            }
            if facts[i].fault {
                site.channels.insert(Channel::Fault);
            }
            let row = &self.rows[i];
            todo.extend_from_slice(&row.links);
            let Kind::Op(op) = &row.kind else { continue };
            for item in op.def.effect.split(',').map(str::trim) {
                let chan = match item {
                    "explicit-key" => Channel::Rng,
                    s if s.starts_with("visible(") => Channel::Visible(s),
                    _ => continue,
                };
                site.channels.insert(chan);
            }
            for key in op.ports() {
                site.ports.entry(key).or_default().push(i);
            }
        }
        site
    }

    fn bodies(&self, instances: &[usize], facts: &[Facts]) -> Site<'_> {
        let roots = instances
            .iter()
            .flat_map(|&i| {
                let row = &self.rows[i];
                &row.links[..row.regions]
            })
            .copied()
            .collect();
        self.site(roots, facts)
    }

    // Only a tagged control has ordered arms. Pool each arm across all
    // occurrences of that tag, even when another control uses the same gates.
    fn arm(&self, instances: &[usize], index: usize, facts: &[Facts]) -> Bindings<'_> {
        let roots = instances
            .iter()
            .filter_map(|&i| {
                let row = &self.rows[i];
                (row.regions > 1 && index < row.regions).then(|| row.links[index])
            })
            .collect();
        self.site(roots, facts).ports
    }

    // Ordinary data dependencies may become unused. Linear sources and
    // explicitly declared input ports must remain.
    fn removable(&self, key: Port<'_>, uses: &[usize]) -> bool {
        match key {
            Port::Call(_) => true,
            Port::Source(_) => uses.iter().all(|&i| {
                matches!(&self.rows[i].kind, Kind::Op(op) if op.role == Role::Value && !op.ty.linear())
            }),
            _ => false,
        }
    }

    fn same_region(
        &self,
        at: usize,
        other: &Self,
        target: usize,
        same: &Same,
    ) -> Result<Answer, Error> {
        let (inputs, outputs) = self.signature(at)?;
        let (args, results) = other.signature(target)?;
        Ok(Answer::all([
            ports::same_by(inputs, args, &same),
            ports::same_by(outputs, results, &same),
        ]))
    }

    /// What the design before an edit and the one after it have in common: the rows that
    /// stay, and the ports that both have.
    fn kept(&self, path: &[usize], other: &Self) -> Result<Links, Error> {
        let (mut site, mut target) = (self.rows.len() - 1, other.rows.len() - 1);
        let mut links = Links::new(self, other);
        let (mut todo, mut seen) = (vec![], HashSet::new());
        let mut rows = vec![];
        for &edge in path {
            let row = &self.rows[site];
            rows.push(row);
            let links = row.links.iter().enumerate();
            todo.extend(links.filter(|&(at, _)| at != edge).map(|(_, &l)| l));
            site = row.links[edge];
            target = other.rows[target].links[edge];
        }
        while let Some(i) = todo.pop() {
            if seen.insert(i) {
                rows.push(&self.rows[i]);
                todo.extend(&self.rows[i].links)
            }
        }
        let mut dims = vec![];
        for row in rows {
            row.types().for_each(|t| t.dims(&mut dims));
            dims.extend(row.steps())
        }
        let dims: HashSet<_> = dims.into_iter().collect();
        dims.into_iter().for_each(|d| links.row(d));
        // The port of the edit, then the ones that have a name of their own.
        match (&self.rows[site].kind, &other.rows[target].kind) {
            (Kind::Op(a), Kind::Op(b)) => links.port(&a.ty, &b.ty),
            (Kind::Region(_), Kind::Region(_)) => {
                let (inputs, outputs) = self.signature(site)?;
                let (args, results) = other.signature(target)?;
                let old = inputs.iter().zip(args);
                let new = outputs.into_iter().zip(results);
                old.chain(new).for_each(|(a, b)| links.port(a, b));
            }
            _ => (),
        }
        let old = self.site(vec![self.rows.len() - 1], &self.facts()?).ports;
        let new = other
            .site(vec![other.rows.len() - 1], &other.facts()?)
            .ports;
        for (key, uses) in &old {
            let Some(next) = new.get(key) else { continue };
            let left = uses.iter().map(|&i| Ok(self.schema(*key, i)?.types()));
            let left = left.collect::<Result<HashSet<_>, Error>>()?;
            let right = next.iter().map(|&i| Ok(other.schema(*key, i)?.types()));
            let right = right.collect::<Result<HashSet<_>, Error>>()?;
            for a in &left {
                for b in right.iter().filter(|b| b.len() == a.len()) {
                    a.iter().zip(b).for_each(|(a, b)| links.port(a, b))
                }
            }
        }
        Ok(links)
    }

    /// The boundary of an edit. The types may only agree by what the ranges and the
    /// slots of the two designs say, but most agree as they are written.
    pub(crate) fn check_edit(&self, path: &[usize], other: &Self) -> Result<(), Error> {
        let (old, new) = (self.resolved_types()?, other.resolved_types()?);
        let written = old.check_boundary(path, &new, &Type::written);
        if written.is_ok()
            && [self, other]
                .iter()
                .any(|g| Domain::new(&Plain::new(g)).free())
        {
            return Ok(());
        }
        let between = Between::new(vec![
            Part {
                graph: self,
                beside: None,
                links: Links::default(),
            },
            Part {
                graph: other,
                beside: None,
                links: self.kept(path, other)?,
            },
        ]);
        if written.is_err() {
            // The facts have each fixed length, so the sizes stay as the links know them.
            self.check_boundary(path, other, &|a, b| between.same([0, 1], a, b))?
        }
        let possible = |plain: &Plain| {
            let possible = Domain::new(plain).possible(Need::ALL, &mut (1 << 22));
            match possible {
                Answer::Unknown => Err(Error::Limit),
                known => Ok(known == Answer::Yes(())),
            }
        };
        match other.either(possible) {
            Ok(true) => between.possible().or(BOUNDARY),
            // A finished design without any lengths has its own refusal.
            Ok(false) => Ok(()),
            // Joint lengths are also lengths of the finished design.
            Err(_) => match between.possible() {
                Answer::Yes(()) => Ok(()),
                Answer::No | Answer::Unknown => Err(Error::Limit),
            },
        }
    }
    fn check_boundary(&self, path: &[usize], other: &Self, same: &Same) -> Result<(), Error> {
        let before = self.facts()?;
        let after = other.facts()?;
        let (mut site, mut target) = (self.rows.len() - 1, other.rows.len() - 1);
        for &edge in path {
            // Visible names and Rng propagate by union with unchanged
            // siblings. Only Fault can be introduced by an ancestor itself,
            // when the edited predicate ceases to be literal false.
            if after[target].fault && !before[site].fault {
                return Err(CHANNELS);
            }
            let parent = &self.rows[site];
            site = parent.links[edge];
            target = other.rows[target].links[edge];
        }
        match (&self.rows[site].kind, &other.rows[target].kind) {
            (Kind::Op(a), Kind::Op(b)) if a.boundary_role() == b.boundary_role() => {
                same(&a.ty, &b.ty)
            }
            (Kind::Region(_), Kind::Region(_)) => self.same_region(site, other, target, same)?,
            _ => Answer::No,
        }
        .or(BOUNDARY)?;
        let mismatch = Error::Invalid("match each instance's typed ports and state specification");
        // The fresh validator has already checked each declared class
        // on the composed graph. Ordinary calls impose no flow ceiling.
        if !path.is_empty() {
            let left = self.site(vec![site], &before);
            let right = other.site(vec![target], &after);
            if !right.channels.is_subset(&left.channels) {
                return Err(CHANNELS);
            }
        }
        // Check the full identities even on a narrow edit: changing only
        // a body can still change the roles of its caller's formals.
        let left = self.site(vec![self.rows.len() - 1], &before);
        let right = other.site(vec![other.rows.len() - 1], &after);
        if !right.channels.is_subset(&left.channels) {
            return Err(CHANNELS);
        }
        for (key, old) in &left.ports {
            let Some(new) = right.ports.get(key) else {
                if self.removable(*key, old) {
                    continue;
                }
                return Err(mismatch);
            };
            self.same_schemas(*key, old, other, new, same)?
                .or(mismatch.clone())?;
            if matches!(key, Port::Call(_) | Port::Slot(..)) {
                let a = self.bodies(old, &before);
                let b = other.bodies(new, &after);
                if !b.channels.is_subset(&a.channels) {
                    return Err(CHANNELS);
                }
                let slot = |id: &Port| matches!(id, Port::Slot(..));
                self.keep_bindings(&a.ports, other, &b.ports, slot, same)?
                    .or(mismatch.clone())?
            }
            if matches!(key, Port::Slot(..)) {
                let arms = old.iter().map(|&i| self.rows[i].regions).max().unwrap_or(0);
                if arms > 1 {
                    for index in 0..arms {
                        let a = self.arm(old, index, &before);
                        let b = other.arm(new, index, &after);
                        let kept = |id: &Port| right.ports.contains_key(id);
                        self.keep_bindings(&a, other, &b, kept, same)?
                            .or(mismatch.clone())?
                    }
                }
            }
        }
        Ok(())
    }

    fn keep_bindings<'a>(
        &self,
        old: &Bindings<'a>,
        other: &Self,
        new: &Bindings<'_>,
        required: impl Fn(&Port<'a>) -> bool,
        same: &Same,
    ) -> Result<Answer, Error> {
        let mut all = vec![];
        for (key, uses) in old {
            if !required(key) {
                continue;
            }
            let Some(next) = new.get(key) else {
                return Ok(Answer::No);
            };
            all.push(self.same_schemas(*key, uses, other, next, same)?)
        }
        Ok(Answer::all(all))
    }

    fn same_schemas(
        &self,
        key: Port<'_>,
        old: &[usize],
        other: &Self,
        new: &[usize],
        same: &Same,
    ) -> Result<Answer, Error> {
        let left = old
            .iter()
            .map(|&i| self.schema(key, i))
            .collect::<Result<Vec<_>, _>>()?;
        let right = new
            .iter()
            .map(|&i| other.schema(key, i))
            .collect::<Result<Vec<_>, _>>()?;
        // Membership in both directions ignores multiplicity. Use type
        // compatibility rather than hashing raw symbolic dimensions.
        let old = left
            .iter()
            .map(|a| Answer::any(right.iter().map(|b| a.same(b, same))));
        let new = right
            .iter()
            .map(|b| Answer::any(left.iter().map(|a| a.same(b, same))));
        Ok(Answer::all(old.chain(new)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Block,
    Mechanism,
    Region,
    Operation,
}

/// Reported evidence references only. They grant no permission to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Coverage {
    Package {
        package: [u8; 32],
        interface: [u8; 32],
    },
    Extracted {
        graph: [u8; 32],
    },
    Checked(RootId),
    Property {
        root: RootId,
        name: String,
        evidence: [u8; 32],
    },
}
impl Coverage {
    pub fn covers(&self, property: &str) -> bool {
        matches!(self,Self::Property{name,..} if !name.is_empty()&&name==property)
    }
    pub fn replace(
        &self,
        arena: &mut Arena,
        size: Size,
        path: &[usize],
        new: (&AirBuilder, usize),
    ) -> Result<Self, Error> {
        let root = match self {
            Self::Checked(r) | Self::Property { root: r, .. } => *r,
            _ => return Err(Error::Unsupported("validate the design before editing")),
        };
        let g = arena.read(root)?.graph();
        let mut row = g.rows.last().ok_or(Error::Binding)?;
        for &edge in path {
            if matches!(&row.kind,Kind::Op(o) if o.opaque.is_some()) {
                return Err(Error::Unsupported("closed part"));
            }
            row = &g.rows[*row.links.get(edge).ok_or(Error::Binding)?];
        }
        let actual = match &row.kind {
            Kind::Region(_) => Size::Region,
            Kind::Op(o) if o.opaque.is_some() => return Err(Error::Unsupported("closed part")),
            Kind::Op(o) if matches!(o.role, Role::Mechanism(_)) => Size::Mechanism,
            Kind::Op(o) if o.def.name == "call" => Size::Block,
            Kind::Op(_) => Size::Operation,
        };
        if size != actual {
            return Err(Error::Invalid("select the requested kind of part"));
        }
        // The previous proof remains scoped to the old root.
        arena.replace(root, path, new).map(Self::Checked)
    }
}
