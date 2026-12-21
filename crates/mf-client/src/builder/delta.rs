//! Compare reachable designs. A type is a value, but two evaluations with
//! identical operands are still distinct sites.
use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

fn intern<T: Eq + std::hash::Hash>(table: &mut HashMap<T, u32>, value: T, id: u32) -> u32 {
    *table.entry(value).or_insert(id)
}

#[derive(Default)]
struct Tables {
    dims: HashMap<Dimension, u32>,
    types: HashMap<ValueType, u32>,
}
enum Floors {
    Include,
    Ignore,
}

// Within a graph point to the first equal value. For occurrence matching,
// share IDs across graphs and leave floor edits out of the structural key.
impl Tables {
    fn resolve(&mut self, p: &mut Proposal, floors: Floors) -> Option<(Vec<u32>, Vec<u32>)> {
        let mut dim_ids = Vec::new();
        for (i, d) in p.dimensions.iter_mut().enumerate() {
            for j in d.left.iter_mut().chain(&mut d.right) {
                *j = *dim_ids.get(*j as usize)?
            }
            let id = match floors {
                Floors::Include => i,
                Floors::Ignore => self.dims.len(),
            };
            dim_ids.push(intern(&mut self.dims, d.clone(), id as u32));
        }
        let mut type_ids = Vec::new();
        for (i, t) in p.types.iter_mut().enumerate() {
            for j in &mut t.dimensions {
                *j = *dim_ids.get(*j as usize)?
            }
            for j in &mut t.parts {
                *j = *type_ids.get(*j as usize)?
            }
            let id = match floors {
                Floors::Include => i,
                Floors::Ignore => {
                    t.floor = None;
                    self.types.len()
                }
            };
            type_ids.push(intern(&mut self.types, t.clone(), id as u32));
        }
        Some((dim_ids, type_ids))
    }
}

fn resolve(p: &mut Proposal) -> Option<()> {
    let (dim_ids, type_ids) = Tables::default().resolve(p, Floors::Include)?;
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

fn view<'a>(
    b: &'a Builder,
    index: &mut scope::Index,
) -> Option<(Proposal, Option<scope::Scopes<'a>>)> {
    let mut graph = b.proposal.clone();
    let live = reachable::compact(&mut graph, reachable::Order::Wire).ok()?;
    let scopes = index.scopes(b, live, &graph);
    resolve(&mut graph)?;
    reachable::compact(&mut graph, reachable::Order::Comparison).ok()?;
    Some((graph, scopes))
}

// A rule's formals are bound to the written slots, signals and contexts.
// Update sequence affects the design, but does not identify a rule.
#[derive(PartialEq, Eq, Hash)]
struct RuleKey {
    body: u32,
    writes: Vec<Part>,
    signals: Vec<u32>,
    contexts: Vec<(Scope, String)>,
}

fn rule_key(
    l: &Learning,
    scopes: &scope::Scopes,
    u: &Update,
    signals: Option<&HashMap<u32, u32>>,
) -> Option<RuleKey> {
    Some(RuleKey {
        body: scopes.body(u.rule())?,
        writes: u
            .writes
            .iter()
            .map(|&i| l.parts.get(i as usize).cloned())
            .collect::<Option<_>>()?,
        signals: match signals {
            Some(map) => u
                .signals
                .iter()
                .map(|i| map.get(i).copied())
                .collect::<Option<_>>()?,
            None => u.signals.clone(),
        },
        contexts: u
            .contexts
            .iter()
            .map(|&i| {
                let c = l.contexts.get(i as usize)?;
                Some((c.scope(), c.name().to_owned()))
            })
            .collect::<Option<_>>()?,
    })
}

fn pair_learning(
    (x, old): (&Learning, &scope::Scopes),
    (y, new): (&Learning, &scope::Scopes),
    matches: &BTreeMap<u32, u32>,
    pairs: &mut Vec<(u32, u32)>,
    regions: &mut Vec<(u32, u32)>,
) -> bool {
    let mut unresolved = false;
    regions.extend(x.objective.zip(y.objective));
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
    let mut signals = HashMap::<_, VecDeque<_>>::new();
    for (i, s) in y.signals.iter().enumerate() {
        signals
            .entry((s.node(), s.kind(), s.port()))
            .or_default()
            .push_back((i as u32, s.r#type()));
    }
    let mut bindings = HashMap::new();
    for (i, s) in x.signals.iter().enumerate() {
        if let Some(&j) = matches.get(&s.node())
            && let Some((target, t)) = signals
                .get_mut(&(j, s.kind(), s.port()))
                .and_then(VecDeque::pop_front)
        {
            pairs.push((s.r#type(), t));
            bindings.insert(i as u32, target);
        } else {
            unresolved = true;
        }
    }
    let mut groups = HashMap::<RuleKey, (Vec<u32>, Vec<u32>)>::new();
    for u in &x.updates {
        if let Some(k) = rule_key(x, old, u, Some(&bindings)) {
            groups.entry(k).or_default().0.push(u.rule());
        } else {
            unresolved = true;
        }
    }
    for u in &y.updates {
        if let Some(k) = rule_key(y, new, u, None) {
            groups.entry(k).or_default().1.push(u.rule());
        } else {
            unresolved = true;
        }
    }
    for (xs, ys) in groups.into_values() {
        match (xs.as_slice(), ys.as_slice()) {
            ([i], [j]) => regions.push((*i, *j)),
            _ => unresolved = true,
        }
    }
    unresolved
}

impl Builder {
    pub fn diff(&self, other: &Self) -> Delta {
        let mut index = scope::Index::default();
        let (Some((a, old)), Some((b, new))) = (view(self, &mut index), view(other, &mut index))
        else {
            return Delta {
                semantic: self.proposal != other.proposal,
                editorial: self.annotations != other.annotations,
                floors: vec![],
            };
        };
        let (Some(old_scopes), Some(new_scopes)) = (old, new) else {
            return Delta {
                semantic: true,
                editorial: false,
                floors: vec![],
            };
        };
        let mut semantic = a != b;
        let mut editorial = false;
        let mut pairs = Vec::new();
        let left = &self.proposal;
        let right = &other.proposal;
        let mut regions = vec![(left.root(), right.root())];
        // Descend only through corresponding call sites. Two paths with
        // the same pair of bodies have identical local correspondences.
        let mut compared = BTreeSet::new();
        while let Some((i, j)) = regions.pop() {
            if !compared.insert((i, j)) {
                continue;
            }
            let (paired, ambiguous) = old_scopes.corresponding(&new_scopes, i, j);
            semantic |= ambiguous;
            if i == left.root()
                && j == right.root()
                && let (Some(x), Some(y)) = (&left.learning, &right.learning)
            {
                semantic |= pair_learning(
                    (x, &old_scopes),
                    (y, &new_scopes),
                    &paired,
                    &mut pairs,
                    &mut regions,
                );
            }
            for (x, y) in paired {
                editorial |= self.annotations.get(&x) != other.annotations.get(&y);
                let (old, new) = (&left.nodes[x as usize], &right.nodes[y as usize]);
                semantic |= old.derivative != new.derivative || old.role != new.role;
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
