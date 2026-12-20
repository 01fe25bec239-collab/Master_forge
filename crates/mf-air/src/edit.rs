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

fn declared(role: &Role) -> Option<u8> {
    use InfoFlow::*;
    match role {
        Role::Mechanism(name) => Some(
            match name.as_str() {
                "global" | "opaque" => Global,
                "scan/state" => ScanState,
                "causal-mix" => CausalMix,
                "stochastic" => Stochastic,
                _ => Tokenwise,
            }
            .level(),
        ),
        _ => None,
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
    Slot(&'a str, u32),
    Source(&'a Role, u32),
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

    fn port(&self) -> Option<Port<'_>> {
        match (&self.role, self.def.name.as_str()) {
            (Role::Mechanism(name), _) => Some(Port::Slot(name, self.words[1])),
            (_, "call") => Some(Port::Call(self.words[1])),
            (Role::Input, "param") => None,
            (_, "input") if self.role == Role::Input || self.ty.linear() => {
                Some(Port::Source(&self.role, self.words[0]))
            }
            (Role::State(name), kind @ ("state_in" | "state_out")) => {
                Some(Port::State(name, kind == "state_out"))
            }
            (Role::Value | Role::State(_), _) => None,
            (role, _) => Some(Port::Named(role)),
        }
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
type Alternatives<'a> = HashMap<Vec<(&'a str, u32)>, [Bindings<'a>; 2]>;

#[derive(Default)]
struct Site<'a> {
    channels: HashSet<Channel<'a>>,
    ports: Bindings<'a>,
}

struct Facts {
    level: u8,
    slot: bool,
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
                slot: row.links.iter().any(|&j| facts[j].slot),
                fault: row.links.iter().any(|&j| facts[j].fault),
            };
            if let Kind::Op(op) = &row.kind {
                let implementation = op.info_flow().level().max(level(children));
                let class = declared(&op.role).unwrap_or(implementation);
                if implementation > class {
                    return Err(FLOW);
                }
                f.level = f.level.max(class);
                f.slot |= matches!(op.role, Role::Mechanism(_));
                f.fault |= op.def.effect.split(',').any(|s| s.trim() == "may-fail")
                    || op.def.name == "while" && self.must_sequence(row, op);
            }
            facts.push(f);
        }
        Ok(facts)
    }

    pub(crate) fn check_classes(&self) -> Result<(), Error> {
        self.facts().map(drop)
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

    fn schema(&self, i: usize) -> Result<Schema<'_>, Error> {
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
        match op.port() {
            Some(Port::State(..)) => schema.state = op.control.as_ref(),
            Some(Port::Slot(..) | Port::Call(_)) => {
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
            if let Some(key) = op.port() {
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

    // The same conditional may move as a unit. Preserve the distinction
    // between its two alternatives when both bind slots, anchoring that
    // relationship to the participating slot names and instance numbers.
    fn alternatives(&self, facts: &[Facts]) -> Alternatives<'_> {
        let mut groups = Alternatives::new();
        for row in &self.rows {
            if !matches!(&row.kind, Kind::Op(op) if op.def.name == "cond") {
                continue;
            }
            let (a, b) = (row.links[0], row.links[1]);
            if !facts[a].slot || !facts[b].slot {
                continue;
            }
            let arms = [a, b].map(|i| self.site(vec![i], facts).ports);
            let mut ids: Vec<_> = arms
                .iter()
                .flat_map(|arm| arm.keys())
                .filter_map(|key| match key {
                    Port::Slot(name, id) => Some((*name, *id)),
                    _ => None,
                })
                .collect();
            ids.sort_unstable();
            ids.dedup();
            let group = groups.entry(ids).or_default();
            for (side, arm) in group.iter_mut().zip(arms) {
                for (key, uses) in arm {
                    if matches!(key, Port::Slot(..)) {
                        side.entry(key).or_default().extend(uses);
                    }
                }
            }
        }
        groups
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
                if matches!(key, Port::Call(_)) {
                    continue;
                }
                return Err(mismatch);
            };
            if !self.same_schemas(old, other, new)? {
                return Err(mismatch);
            }
            if matches!(key, Port::Call(_) | Port::Slot(..)) {
                let a = self.bodies(old, &before);
                let b = other.bodies(new, &after);
                if !b.channels.is_subset(&a.channels) {
                    return Err(CHANNELS);
                }
                if !self.keep_slots(&a.ports, other, &b.ports)? {
                    return Err(mismatch);
                }
            }
        }
        let alternatives = other.alternatives(&after);
        for (ids, arms) in self.alternatives(&before) {
            if let Some(next) = alternatives.get(&ids) {
                for (a, b) in arms.iter().zip(next) {
                    if !self.keep_slots(a, other, b)? {
                        return Err(mismatch);
                    }
                }
            }
        }
        Ok(())
    }

    fn keep_slots(
        &self,
        old: &Bindings<'_>,
        other: &Self,
        new: &Bindings<'_>,
    ) -> Result<bool, Error> {
        for (key, uses) in old {
            if !matches!(key, Port::Slot(..)) {
                continue;
            }
            let Some(next) = new.get(key) else {
                return Ok(false);
            };
            if !self.same_schemas(uses, other, next)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn same_schemas(&self, old: &[usize], other: &Self, new: &[usize]) -> Result<bool, Error> {
        let left = old
            .iter()
            .map(|&i| self.schema(i))
            .collect::<Result<Vec<_>, _>>()?;
        let right = new
            .iter()
            .map(|&i| other.schema(i))
            .collect::<Result<Vec<_>, _>>()?;
        // Membership in both directions ignores multiplicity. Use type
        // compatibility rather than hashing raw symbolic dimensions.
        Ok(left.iter().all(|a| right.iter().any(|b| a.same(b)))
            && right.iter().all(|b| left.iter().any(|a| a.same(b))))
    }
}
