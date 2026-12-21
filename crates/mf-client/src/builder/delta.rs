//! Compare reachable designs. A type is a value, but two evaluations with
//! identical operands are still distinct sites.
use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

fn intern<T: Eq + std::hash::Hash>(table: &mut HashMap<T, u32>, value: T, id: u32) -> u32 {
    *table.entry(value).or_insert(id)
}

// Resolve backward links bottom up. Refer to the first equal value so the
// existing reachability pass drops duplicate dimensions and types.
fn resolve(p: &mut Proposal) -> Option<()> {
    let mut dims = HashMap::new();
    let mut dim_ids = Vec::new();
    for (i, d) in p.dimensions.iter_mut().enumerate() {
        for j in d.left.iter_mut().chain(&mut d.right) {
            *j = *dim_ids.get(*j as usize)?
        }
        dim_ids.push(intern(&mut dims, d.clone(), i as u32));
    }
    let mut types = HashMap::new();
    let mut type_ids = Vec::new();
    for (i, t) in p.types.iter_mut().enumerate() {
        for j in &mut t.dimensions {
            *j = *dim_ids.get(*j as usize)?
        }
        for j in &mut t.parts {
            *j = *type_ids.get(*j as usize)?
        }
        type_ids.push(intern(&mut types, t.clone(), i as u32));
    }
    for n in &mut p.nodes {
        if let Some(d) = n.flow.as_mut().and_then(|f| f.steps.as_mut()) {
            *d = *dim_ids.get(*d as usize)?;
        }
    }
    let learning = p.learning.iter_mut();
    for id in p
        .nodes
        .iter_mut()
        .filter_map(|n| n.r#type.as_mut())
        .chain(p.regions.iter_mut().flat_map(|r| &mut r.parameters))
        .chain(learning.flat_map(|l| {
            l.signals
                .iter_mut()
                .filter_map(|s| s.r#type.as_mut())
                .chain(l.contexts.iter_mut().filter_map(|c| c.r#type.as_mut()))
        }))
    {
        *id = *type_ids.get(*id as usize)?;
    }
    Some(())
}

#[derive(Default)]
struct Sites {
    nodes: HashMap<Node, u32>,
    children: HashMap<Vec<u32>, u32>,
}

struct View {
    graph: Proposal,
    // Matched producer and occurrence -> original draft handle.
    ports: BTreeMap<(u32, usize), u32>,
}

impl Sites {
    fn view(&mut self, b: &Builder) -> Option<View> {
        let mut graph = b.proposal.clone();
        resolve(&mut graph)?;
        let live = reachable::compact(&mut graph, reachable::Order::Comparison).ok()?;
        let mut keys = vec![None; live.nodes.len()];
        let mut visits = vec![(0, 0); graph.nodes.len()];
        // Builder operands and child yields precede their users. Compare
        // producer identity independently of floor edits and output order.
        for (old, at) in live.nodes.into_iter().enumerate() {
            let Some(at) = at else { continue };
            let mut key = b.proposal.nodes[old].clone();
            // Shape handles, including scan length, are local to the draft.
            // The resolved graph above still compares their actual values.
            key.r#type = None;
            if let Some(flow) = &mut key.flow {
                flow.steps = None;
            }
            for j in &mut key.operands {
                *j = keys[*j as usize]?;
            }
            for r in &mut key.regions {
                let child = &b.proposal.regions[*r as usize];
                let results = child
                    .results
                    .iter()
                    .map(|&j| keys[j as usize])
                    .collect::<Option<Vec<_>>>()?;
                let id = self.children.len() as u32;
                *r = intern(&mut self.children, results, id);
            }
            let id = self.nodes.len() as u32;
            let key = intern(&mut self.nodes, key, id);
            keys[old] = Some(key);
            visits[at as usize] = (key, old as u32);
        }
        let mut counts = HashMap::new();
        let mut ports = BTreeMap::new();
        for (key, old) in visits {
            let count = counts.entry(key).or_insert(0);
            ports.insert((key, *count), old);
            *count += 1;
        }
        Some(View { graph, ports })
    }
}

impl Builder {
    pub fn diff(&self, other: &Self) -> Delta {
        let mut sites = Sites::default();
        let (Some(a), Some(b)) = (sites.view(self), sites.view(other)) else {
            return Delta {
                semantic: self.proposal != other.proposal,
                editorial: self.annotations != other.annotations,
                floors: vec![],
            };
        };
        let mut matches = HashMap::new();
        let mut editorial = false;
        let mut pairs = Vec::new();
        let left = &self.proposal;
        let right = &other.proposal;
        let mut regions = BTreeSet::from([(left.root(), right.root())]);
        for (key, &i) in &a.ports {
            let Some(&j) = b.ports.get(key) else {
                editorial |= self.annotations.contains_key(&i);
                continue;
            };
            matches.insert(i, j);
            editorial |= self.annotations.get(&i) != other.annotations.get(&j);
            let (x, y) = (&left.nodes[i as usize], &right.nodes[j as usize]);
            pairs.push((x.r#type(), y.r#type()));
            regions.extend(x.regions.iter().copied().zip(y.regions.iter().copied()));
        }
        editorial |= b
            .ports
            .iter()
            .any(|(key, j)| !a.ports.contains_key(key) && other.annotations.contains_key(j));
        if let (Some(x), Some(y)) = (&left.learning, &right.learning) {
            regions.extend(x.objective.zip(y.objective));
            // Signals correspond by source occurrence, kind and result port.
            let signals = y
                .signals
                .iter()
                .map(|s| ((s.node(), s.kind(), s.port()), s.r#type()))
                .collect::<HashMap<_, _>>();
            for s in &x.signals {
                if let Some(&j) = matches.get(&s.node())
                    && let Some(&t) = signals.get(&(j, s.kind(), s.port()))
                {
                    pairs.push((s.r#type(), t));
                }
            }
            // Rule formals are ordered by the slots being updated. Match
            // successive writes to those slots in the declared sequence.
            let writers = |l: &Learning| {
                let mut writes = HashMap::<_, Vec<_>>::new();
                for u in &l.updates {
                    let slots = u
                        .writes
                        .iter()
                        .map(|&i| l.parts.get(i as usize).map(|p| (p.slot(), p.instance())))
                        .collect::<Option<Vec<_>>>();
                    if let Some(slots) = slots {
                        writes.entry(slots).or_default().push(u.rule());
                    }
                }
                writes
            };
            let updated = writers(y);
            for (slots, old) in writers(x) {
                if let Some(new) = updated.get(&slots) {
                    regions.extend(old.into_iter().zip(new.iter().copied()));
                }
            }
            let contexts = y
                .contexts
                .iter()
                .map(|c| ((c.scope(), c.name()), c.r#type()))
                .collect::<HashMap<_, _>>();
            for c in &x.contexts {
                if let Some(&t) = contexts.get(&(c.scope(), c.name())) {
                    pairs.push((c.r#type(), t));
                }
            }
        }
        for (i, j) in regions {
            pairs.extend(
                left.regions[i as usize]
                    .parameters
                    .iter()
                    .copied()
                    .zip(right.regions[j as usize].parameters.iter().copied()),
            );
        }
        let mut seen = BTreeSet::new();
        let mut floors = BTreeSet::new();
        while let Some((i, j)) = pairs.pop() {
            if !seen.insert((i, j)) {
                continue;
            }
            let (x, y) = (&left.types[i as usize], &right.types[j as usize]);
            if x.kind != y.kind || x.element != y.element {
                continue;
            }
            if x.floor != y.floor {
                floors.insert((i, x.floor, y.floor));
            }
            pairs.extend(x.parts.iter().copied().zip(y.parts.iter().copied()));
        }
        Delta {
            semantic: a.graph != b.graph,
            editorial,
            floors: floors.into_iter().map(|(i, x, y)| (Ty(i), x, y)).collect(),
        }
    }
}
