//! Substitution contracts for validated, projected graphs. Only explicit
//! identities bind across an edit. Each holds a set of compatible schemas,
//! independent of operand order, sharing and invocation counts.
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

const FLOW: Error = Error::Invalid("keep information flow within the site's class");
const CHANNELS: Error = Error::Invalid("use only effect channels available at the site");

const UNDECLARED: Error =
    Error::Invalid("declare the information-flow class of the mechanism slot");
const WRITING: Error = Error::Invalid("name the writing axis at a slot port");
const DIRECTION: Error =
    Error::Invalid("run each scan over the writing axis in the writing direction");

/// The ceiling of a slot comes from its declared class alone.
fn declared(role: &Role) -> Result<Option<u8>, Error> {
    match role {
        Role::Mechanism(Slot {
            class: InfoFlow::DerivedFromRegions,
            ..
        }) => Err(UNDECLARED),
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

impl Schema<'_> {
    fn same(&self, other: &Self) -> bool {
        self.result.compatible(other.result)
            && self.roles == other.roles
            && self.state == other.state
            && ports::same(self.inputs.iter().copied(), other.inputs.iter().copied())
            && self.regions.len() == other.regions.len()
            && self
                .regions
                .iter()
                .zip(&other.regions)
                .all(|((p, r), (q, s))| {
                    ports::same(*p, *q) && ports::same(r.iter().copied(), s.iter().copied())
                })
    }
}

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

    // An autoregressive part refuses a scan that reads later positions first.
    // The axis is found by its length expression, since a port type carries
    // no axis role.
    // ponytail: a second axis with an equal length counts as the writing axis.
    // The refusal is safe. A named length (T) avoids it, axis roles would end it.
    fn check_writing(&self) -> Result<(), Error> {
        let mut parts: HashMap<(&Dim, bool), Vec<usize>> = HashMap::new();
        for (i, row) in self.rows.iter().enumerate() {
            let Kind::Op(op) = &row.kind else { continue };
            let Role::Mechanism(Slot {
                writing: Some(w), ..
            }) = &op.role
            else {
                continue;
            };
            let port = row.links[row.regions..].get(w.port).ok_or(WRITING)?;
            let Type::Tensor(_, dims) = self.value_type(*port)? else {
                return Err(WRITING);
            };
            let length = dims.get(w.axis).ok_or(WRITING)?;
            self.check_direction(i, length, w.backward)?;
            parts
                .entry((length, w.backward))
                .or_default()
                .extend(&row.links[..row.regions]);
        }
        for ((length, backward), mut todo) in parts {
            let mut seen = HashSet::new();
            while let Some(i) = todo.pop() {
                if seen.insert(i) {
                    self.check_direction(i, length, backward)?;
                    todo.extend_from_slice(&self.rows[i].links);
                }
            }
        }
        Ok(())
    }

    fn check_direction(&self, i: usize, length: &Dim, backward: bool) -> Result<(), Error> {
        let row = &self.rows[i];
        let Kind::Op(op) = &row.kind else {
            return Ok(());
        };
        if op.def.name != "scan" {
            return Ok(());
        }
        let (steps, reverse) = match &op.control {
            Some(Control::Scan { steps, reverse, .. }) => (steps, *reverse),
            // The original form runs forward over the vector after its carries.
            _ => {
                let carries = self.signature(row.links[0])?.1.len();
                match self.value_type(row.links[row.regions + carries])? {
                    Type::Tensor(_, dims) => (&dims[0], false),
                    _ => return Err(Error::Binding),
                }
            }
        };
        if reverse != backward && steps.equivalent(length) {
            return Err(DIRECTION);
        }
        Ok(())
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

    fn same_region(&self, at: usize, other: &Self, target: usize) -> Result<bool, Error> {
        let (inputs, outputs) = self.signature(at)?;
        let (args, results) = other.signature(target)?;
        Ok(ports::same(inputs, args) && ports::same(outputs, results))
    }

    pub(crate) fn check_edit(&self, path: &[usize], other: &Self) -> Result<(), Error> {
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
            (Kind::Op(a), Kind::Op(b))
                if a.ty.compatible(&b.ty) && a.boundary_role() == b.boundary_role() => {}
            (Kind::Region(_), Kind::Region(_)) if self.same_region(site, other, target)? => (),
            _ => return Err(Error::Invalid("match the replacement port type and role")),
        }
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
            if !self.same_schemas(*key, old, other, new)? {
                return Err(mismatch);
            }
            if matches!(key, Port::Call(_) | Port::Slot(..)) {
                let a = self.bodies(old, &before);
                let b = other.bodies(new, &after);
                if !b.channels.is_subset(&a.channels) {
                    return Err(CHANNELS);
                }
                if !self
                    .keep_bindings(&a.ports, other, &b.ports, |id| matches!(id, Port::Slot(..)))?
                {
                    return Err(mismatch);
                }
            }
            if matches!(key, Port::Slot(..)) {
                let arms = old.iter().map(|&i| self.rows[i].regions).max().unwrap_or(0);
                if arms > 1 {
                    for index in 0..arms {
                        let a = self.arm(old, index, &before);
                        let b = other.arm(new, index, &after);
                        if !self.keep_bindings(&a, other, &b, |id| right.ports.contains_key(id))? {
                            return Err(mismatch);
                        }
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
    ) -> Result<bool, Error> {
        for (key, uses) in old {
            if !required(key) {
                continue;
            }
            let Some(next) = new.get(key) else {
                return Ok(false);
            };
            if !self.same_schemas(*key, uses, other, next)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn same_schemas(
        &self,
        key: Port<'_>,
        old: &[usize],
        other: &Self,
        new: &[usize],
    ) -> Result<bool, Error> {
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
        Ok(left.iter().all(|a| right.iter().any(|b| a.same(b)))
            && right.iter().all(|b| left.iter().any(|a| a.same(b))))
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
