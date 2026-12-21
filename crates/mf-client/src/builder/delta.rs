//! Compare reachable designs. A type is a value, but two evaluations with
//! identical operands are still distinct sites.
use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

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

struct View {
    graph: Proposal,
    labels: BTreeSet<u32>,
}

fn view(b: &Builder) -> Option<View> {
    let mut graph = b.proposal.clone();
    let live = reachable::compact(&mut graph, reachable::Order::Wire).ok()?;
    resolve(&mut graph)?;
    reachable::compact(&mut graph, reachable::Order::Comparison).ok()?;
    let labels = b
        .annotations
        .keys()
        .copied()
        .filter(|&id| live.nodes[id as usize].is_some())
        .collect();
    Some(View { graph, labels })
}

// A clone or a replay of the same source revision keeps its draft port
// handles. Comparing the common command prefix also covers two edits that
// diverged after that revision. Independently allocated handles have no
// meaning outside their own draft.
fn shared_ports(a: &Builder, b: &Builder) -> usize {
    let prefix = a
        .calls
        .iter()
        .zip(&b.calls)
        .take_while(|(x, y)| x == y)
        .count();
    a.revisions
        .iter()
        .rev()
        .find(|(end, _)| *end <= prefix)
        .map_or(0, |&(_, n)| n)
}

// Walk one lexical scope in ordered first-use order, emitting operands
// before users. Child bodies are paired only through corresponding calls.
fn local(p: &Proposal, region: u32) -> Vec<u32> {
    let mut stack = Vec::new();
    if region == p.root()
        && let Some(l) = &p.learning
    {
        stack.extend(l.signals.iter().rev().map(|s| (s.node(), false)));
    }
    stack.extend(
        p.regions[region as usize]
            .results
            .iter()
            .rev()
            .map(|&i| (i, false)),
    );
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    while let Some((i, done)) = stack.pop() {
        if done {
            rows.push(i);
        } else if seen.insert(i) {
            stack.push((i, true));
            stack.extend(
                p.nodes[i as usize]
                    .operands
                    .iter()
                    .rev()
                    .map(|&j| (j, false)),
            );
        }
    }
    rows
}

fn corresponding(a: &Proposal, b: &Proposal, i: u32, j: u32, shared: usize) -> BTreeMap<u32, u32> {
    let old = local(a, i);
    let new = local(b, j);
    let known = |id: u32| (id as usize) < shared;
    let mut matched = BTreeMap::new();
    let mut retained = BTreeSet::new();
    // An operand key always uses the right draft's bound handles. Repeated
    // evaluations with the same bindings remain distinct ordered uses.
    let mut available = HashMap::<_, VecDeque<_>>::new();
    for y in new {
        if known(y) {
            retained.insert(y);
        } else {
            let n = &b.nodes[y as usize];
            available
                .entry((n.operation(), n.setting, &n.role, n.operands.clone()))
                .or_default()
                .push_back(y);
        }
    }
    for x in old {
        if known(x) {
            if retained.contains(&x) {
                matched.insert(x, x);
            }
            continue;
        }
        let n = &a.nodes[x as usize];
        let Some(inputs) = n
            .operands
            .iter()
            .map(|o| matched.get(o).copied())
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let key = (n.operation(), n.setting, &n.role, inputs);
        if let Some(y) = available.get_mut(&key).and_then(VecDeque::pop_front) {
            matched.insert(x, y);
        }
    }
    matched
}

impl Builder {
    pub fn diff(&self, other: &Self) -> Delta {
        let (Some(mut a), Some(mut b)) = (view(self), view(other)) else {
            return Delta {
                semantic: self.proposal != other.proposal,
                editorial: self.annotations != other.annotations,
                floors: vec![],
            };
        };
        let shared = shared_ports(self, other);
        let mut matches = HashMap::new();
        let mut editorial = false;
        let mut pairs = Vec::new();
        let left = &self.proposal;
        let right = &other.proposal;
        let mut regions = vec![(left.root(), right.root())];
        if let (Some(x), Some(y)) = (&left.learning, &right.learning) {
            regions.extend(x.objective.zip(y.objective));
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
        // Descend only through corresponding call sites. Two paths with
        // the same pair of bodies have identical local correspondences.
        let mut compared = BTreeSet::new();
        while let Some((i, j)) = regions.pop() {
            if !compared.insert((i, j)) {
                continue;
            }
            for (x, y) in corresponding(left, right, i, j, shared) {
                if i == left.root() && j == right.root() {
                    matches.insert(x, y);
                }
                a.labels.remove(&x);
                b.labels.remove(&y);
                editorial |= self.annotations.get(&x) != other.annotations.get(&y);
                let (old, new) = (&left.nodes[x as usize], &right.nodes[y as usize]);
                pairs.push((old.r#type(), new.r#type()));
                regions.extend(old.regions.iter().copied().zip(new.regions.iter().copied()));
            }
            pairs.extend(
                left.regions[i as usize]
                    .parameters
                    .iter()
                    .copied()
                    .zip(right.regions[j as usize].parameters.iter().copied()),
            );
        }
        editorial |= !a.labels.is_empty() || !b.labels.is_empty();
        if let (Some(x), Some(y)) = (&left.learning, &right.learning) {
            let mut signals = HashMap::<_, VecDeque<_>>::new();
            for s in &y.signals {
                signals
                    .entry((s.node(), s.kind(), s.port()))
                    .or_default()
                    .push_back(s.r#type());
            }
            for s in &x.signals {
                if let Some(&j) = matches.get(&s.node())
                    && let Some(t) = signals
                        .get_mut(&(j, s.kind(), s.port()))
                        .and_then(VecDeque::pop_front)
                {
                    pairs.push((s.r#type(), t));
                }
            }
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
