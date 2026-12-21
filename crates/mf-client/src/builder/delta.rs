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

mod scope;
pub(super) use scope::History;

fn view(b: &Builder) -> Option<(Proposal, reachable::LiveIds)> {
    let mut graph = b.proposal.clone();
    let live = reachable::compact(&mut graph, reachable::Order::Wire).ok()?;
    resolve(&mut graph)?;
    reachable::compact(&mut graph, reachable::Order::Comparison).ok()?;
    Some((graph, live))
}

impl Builder {
    pub fn diff(&self, other: &Self) -> Delta {
        let (Some((a, live_a)), Some((b, live_b))) = (view(self), view(other)) else {
            return Delta {
                semantic: self.proposal != other.proposal,
                editorial: self.annotations != other.annotations,
                floors: vec![],
            };
        };
        let mut index = scope::Index::default();
        let old_scopes = index.scopes(self, &live_a);
        let new_scopes = index.scopes(other, &live_b);
        let mut semantic = a != b;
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
            let (paired, ambiguous) = old_scopes.corresponding(&new_scopes, i, j);
            semantic |= ambiguous;
            for (x, y) in paired {
                if i == left.root() && j == right.root() {
                    matches.insert(x, y);
                }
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
            semantic: semantic || !floors.is_empty(),
            editorial,
            floors: floors.into_iter().map(|(i, x, y)| (Ty(i), x, y)).collect(),
        }
    }
}
