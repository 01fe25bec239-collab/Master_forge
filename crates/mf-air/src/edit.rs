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

fn declared(role: &Role) -> InfoFlow {
    use InfoFlow::*;
    match role {
        Role::Mechanism(name) => match name.as_str() {
            "global" | "opaque" => Global,
            "scan/state" => ScanState,
            "causal-mix" => CausalMix,
            "stochastic" => Stochastic,
            _ => Tokenwise,
        },
        _ => Tokenwise,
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
    Resource(&'a Role, u32),
    State(&'a str, bool),
    Named(&'a Role),
}

impl Op {
    fn port(&self) -> Option<Port<'_>> {
        match (&self.role, self.def.name.as_str()) {
            (Role::Mechanism(_), _) | (_, "call") => {
                Some(Port::Instance(&self.role, self.words[1]))
            }
            (_, "input") if self.ty.linear() => Some(Port::Resource(&self.role, self.words[0])),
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
    channels: HashSet<Channel<'a>>,
    ports: HashMap<Port<'a>, Vec<usize>>,
}

impl AirBuilder {
    // Walk a DAG once per site. A child's operations contribute to its
    // caller's flow and effects, but its named ports have their own scope.
    fn site(&self, root: usize, body: bool) -> Site<'_> {
        let mut site = Site::default();
        let mut todo = vec![];
        if body {
            // The actuals are evaluated outside this slot. A conditional's
            // two arms together implement the slot and share its allowance.
            let r = &self.rows[root];
            todo.extend(r.links[..r.regions].iter().map(|&j| (j, true)));
        } else {
            todo.push((root, true))
        }
        let mut seen = HashSet::new();
        while let Some((i, local)) = todo.pop() {
            if !seen.insert((i, local)) {
                continue;
            }
            let row = &self.rows[i];
            let (children, args) = row.links.split_at(row.regions);
            todo.extend(args.iter().map(|&j| (j, local)));
            let Kind::Op(op) = &row.kind else { continue };
            site.level = site
                .level
                .max(op.info_flow().level())
                .max(declared(&op.role).level());
            for item in op.def.effect.split(',').map(str::trim) {
                let chan = match item {
                    "explicit-key" => Channel::Rng,
                    "may-fail" => Channel::Fault,
                    s if s.starts_with("visible(") => Channel::Visible(s),
                    _ => continue,
                };
                site.channels.insert(chan);
            }
            if op.def.name == "while" && self.must_sequence(row, op) {
                site.channels.insert(Channel::Fault);
            }
            let port = op.port();
            let nested = matches!(port, Some(Port::Instance(..)));
            if local && let Some(key) = port {
                site.ports.entry(key).or_default().push(i);
            }
            todo.extend(children.iter().map(|&j| (j, local && !nested)));
        }
        site
    }

    fn same_region(&self, at: usize, other: &Self, target: usize) -> Result<bool, Error> {
        let (inputs, outputs) = self.signature(at)?;
        let (args, results) = other.signature(target)?;
        Ok(ports::same(inputs, args) && ports::same(outputs, results))
    }

    pub(crate) fn check_edit(
        &self,
        site: usize,
        owner: Option<(usize, usize)>,
        other: &Self,
        target: usize,
    ) -> Result<(), Error> {
        match (&self.rows[site].kind, &other.rows[target].kind) {
            (Kind::Op(a), Kind::Op(b)) if a.ty.compatible(&b.ty) && a.role == b.role => (),
            (Kind::Region(_), Kind::Region(_)) if self.same_region(site, other, target)? => (),
            _ => return Err(Error::Invalid("match the replacement port type and role")),
        }
        let mismatch = Error::Invalid("match each instance's typed ports and state specification");
        let allowance = match owner {
            Some((p, edge)) if edge < self.rows[p].regions => match &self.rows[p].kind {
                Kind::Op(op) => declared(&op.role).level(),
                _ => 0,
            },
            _ => 0,
        };
        let mut work = vec![(site, target, allowance, false)];
        let mut seen = HashSet::new();
        while let Some((old, new, allowance, body)) = work.pop() {
            if !seen.insert((old, new, allowance, body)) {
                continue;
            }
            let left = self.site(old, body);
            let right = other.site(new, body);
            if right.level > left.level.max(allowance) {
                return Err(Error::Invalid(
                    "keep information flow within the site's class",
                ));
            }
            if !right.channels.is_subset(&left.channels) {
                return Err(Error::Invalid(
                    "use only effect channels available at the site",
                ));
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
                            work.push((i, j, declared(&op.role).level(), true));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
