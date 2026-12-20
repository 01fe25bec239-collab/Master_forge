//! Substitution contracts for already validated, projected graphs. Each
//! call instance owns its formal ports. Operand order and sharing of a
//! callee are independent of the identity of those ports.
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

#[derive(Debug, Hash, PartialEq, Eq)]
enum Port<'a> {
    Instance(&'a Role, u32),
    Source(&'a Role, &'a str, u32),
    Arm(&'a str, usize),
    State(&'a str, bool),
    Named(&'a Role),
}

impl Op {
    fn port(&self) -> Option<Port<'_>> {
        match (&self.role, self.def.name.as_str()) {
            (Role::Mechanism(_), _) => Some(Port::Instance(&self.role, self.words[1])),
            (Role::Input, kind @ ("input" | "param")) => {
                Some(Port::Source(&self.role, kind, self.words[0]))
            }
            (_, "input") if self.ty.linear() => {
                Some(Port::Source(&self.role, "input", self.words[0]))
            }
            (Role::State(name), kind @ ("state_in" | "state_out")) => {
                Some(Port::State(name, kind == "state_out"))
            }
            (Role::Value | Role::State(_), _) => None,
            (role, _) => Some(Port::Named(role)),
        }
    }
}

#[derive(Default)]
struct Site<'a> {
    level: u8,
    inferred: Option<u8>,
    channels: HashSet<Channel<'a>>,
    ports: HashMap<Port<'a>, Vec<usize>>,
}

#[derive(Copy, Clone, Eq, PartialEq, Hash)]
enum Scope {
    Replacement,
    Body,
    ArmBindings,
}

struct Facts {
    level: u8,
    binds: bool,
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
                binds: row.links.iter().any(|&j| facts[j].binds),
                fault: row.links.iter().any(|&j| facts[j].fault),
            };
            if let Kind::Op(op) = &row.kind {
                let implementation = op.info_flow().level().max(level(children));
                let class = declared(&op.role).unwrap_or(implementation);
                if implementation > class {
                    return Err(FLOW);
                }
                f.level = f.level.max(class);
                f.binds |= op.port().is_some();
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

    // Each control arm has a separate binding scope. Their effects and
    // flow still belong to the containing site as a whole.
    fn site(&self, root: usize, body: bool, facts: &[Facts]) -> Site<'_> {
        let mut site = Site::default();
        let mut todo = vec![];
        if body {
            let r = &self.rows[root];
            for (arm, &j) in r.links[..r.regions].iter().enumerate() {
                site.level = site.level.max(facts[j].level);
                if r.regions > 1 && facts[j].binds {
                    site.ports
                        .entry(Port::Arm("body", arm))
                        .or_default()
                        .push(j);
                }
                todo.push((j, r.regions == 1));
            }
        } else {
            site.level = facts[root].level;
            todo.push((root, true))
        }
        let mut seen = HashSet::new();
        while let Some((i, local)) = todo.pop() {
            if !seen.insert((i, local)) {
                continue;
            }
            if facts[i].fault {
                site.channels.insert(Channel::Fault);
            }
            let row = &self.rows[i];
            let (children, args) = row.links.split_at(row.regions);
            todo.extend(args.iter().map(|&j| (j, local)));
            let Kind::Op(op) = &row.kind else { continue };
            for item in op.def.effect.split(',').map(str::trim) {
                let chan = match item {
                    "explicit-key" => Channel::Rng,
                    s if s.starts_with("visible(") => Channel::Visible(s),
                    _ => continue,
                };
                site.channels.insert(chan);
            }
            todo.extend(children.iter().map(|&j| (j, false)));
            if !local {
                continue;
            }
            if let Some(key) = op.port() {
                site.ports.entry(key).or_default().push(i);
            }
            if matches!(op.role, Role::Mechanism(_)) {
                continue;
            }
            for (arm, &j) in children.iter().enumerate() {
                if op.def.name == "call" {
                    // An ordinary call scopes its nested bindings. Without
                    // any, its number and use count are incidental. Infer
                    // the flow of those bodies independently of actuals.
                    if facts[j].binds {
                        site.ports
                            .entry(Port::Instance(&op.role, op.words[1]))
                            .or_default()
                            .push(i);
                    } else {
                        site.inferred = site.inferred.max(Some(facts[j].level));
                    }
                } else if facts[j].binds {
                    site.ports
                        .entry(Port::Arm(&op.def.name, arm))
                        .or_default()
                        .push(j);
                }
            }
        }
        site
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
        let mut allowance = None;
        for &edge in path {
            // Visible names and Rng propagate by union with unchanged
            // siblings. Only Fault can be introduced by an ancestor itself,
            // when the edited predicate ceases to be literal false.
            if after[target].fault && !before[site].fault {
                return Err(CHANNELS);
            }
            let parent = &self.rows[site];
            allowance = match &parent.kind {
                Kind::Op(op) if edge < parent.regions => declared(&op.role),
                _ => None,
            };
            site = parent.links[edge];
            target = other.rows[target].links[edge];
        }
        match (&self.rows[site].kind, &other.rows[target].kind) {
            (Kind::Op(a), Kind::Op(b)) if a.ty.compatible(&b.ty) && a.role == b.role => (),
            (Kind::Region(_), Kind::Region(_)) if self.same_region(site, other, target)? => (),
            _ => return Err(Error::Invalid("match the replacement port type and role")),
        }
        let mismatch = Error::Invalid("match each instance's typed ports and state specification");
        let mut work = vec![(site, target, allowance, Scope::Replacement)];
        let mut seen = HashSet::new();
        while let Some((old, new, allowance, scope)) = work.pop() {
            if !seen.insert((old, new, allowance, scope)) {
                continue;
            }
            let body = scope == Scope::Body;
            let left = self.site(old, body, &before);
            let right = other.site(new, body, &after);
            if scope != Scope::ArmBindings {
                if right.level > allowance.unwrap_or(left.level)
                    || matches!((left.inferred, right.inferred), (Some(a), Some(b)) if b > a)
                {
                    return Err(FLOW);
                }
                if !right.channels.is_subset(&left.channels) {
                    return Err(CHANNELS);
                }
            }
            if left.ports.len() != right.ports.len() {
                return Err(mismatch);
            }
            for (key, instances) in left.ports {
                let replacements = right.ports.get(&key).ok_or_else(|| mismatch.clone())?;
                // Check each use against the binding. A copied or shared
                // body must not create a Cartesian product of invocations.
                let pairs = instances
                    .iter()
                    .map(|&i| (i, replacements[0]))
                    .chain(replacements[1..].iter().map(|&j| (instances[0], j)));
                for (i, j) in pairs {
                    if matches!(key, Port::Arm(..)) {
                        work.push((i, j, None, Scope::ArmBindings));
                        continue;
                    }
                    let a = &self.rows[i];
                    let b = &other.rows[j];
                    let (Kind::Op(op), Kind::Op(next)) = (&a.kind, &b.kind) else {
                        return Err(mismatch);
                    };
                    if !op.ty.compatible(&next.ty)
                        || (matches!(key, Port::State(..)) && op.control != next.control)
                    {
                        return Err(mismatch);
                    }
                    if matches!(key, Port::Instance(..)) {
                        let (regions, inputs) = a.links.split_at(a.regions);
                        let (children, args) = b.links.split_at(b.regions);
                        if regions.len() != children.len() || inputs.len() != args.len() {
                            return Err(mismatch);
                        }
                        for (&x, &y) in inputs.iter().zip(args) {
                            if !self.value_type(x)?.compatible(other.value_type(y)?) {
                                return Err(mismatch);
                            }
                        }
                        for (&r, &s) in regions.iter().zip(children) {
                            if !self.same_region(r, other, s)? {
                                return Err(mismatch);
                            }
                        }
                        if !regions.is_empty() {
                            work.push((i, j, declared(&op.role), Scope::Body));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
