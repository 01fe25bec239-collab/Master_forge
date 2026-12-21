//! Match only live occurrences in paired lexical scopes.
use super::*;

// Walk one lexical scope in ordered first-use order, emitting operands
// before users. Child bodies are paired only through corresponding calls.
fn local(p: &Proposal, region: u32, signals: bool) -> Option<Vec<u32>> {
    let mut stack = Vec::new();
    if signals
        && region == p.root()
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
                p.nodes
                    .get(i as usize)?
                    .operands
                    .iter()
                    .rev()
                    .map(|&j| (j, false)),
            );
        }
    }
    Some(rows)
}

// Region results and operands are immutable. Keep the previous values of
// editable fields only when an edit follows a saved region. This lets us
// reconstruct its live source rows on demand, including after source replay.
#[derive(Default, Clone, Debug)]
pub(in crate::builder) struct History {
    nodes: BTreeMap<(u32, usize), Editable>,
    floors: BTreeMap<(u32, usize), Option<i32>>,
    labels: BTreeMap<(u32, usize), Option<Annotation>>,
}
#[derive(Clone, Debug)]
struct Editable {
    role: Option<Role>,
    derivative: Option<Vec<u8>>,
}
impl History {
    pub(in crate::builder) fn node(&mut self, port: u32, end: usize, n: &Node) {
        if end > 0 {
            self.nodes.entry((port, end)).or_insert_with(|| Editable {
                role: n.role.clone(),
                derivative: n.derivative.clone(),
            });
        }
    }

    pub(in crate::builder) fn floor(&mut self, ty: u32, end: usize, before: Option<i32>) {
        self.floors.entry((ty, end)).or_insert(before);
    }
    pub(in crate::builder) fn annotate(
        &mut self,
        port: u32,
        end: usize,
        before: Option<&Annotation>,
    ) {
        self.labels
            .entry((port, end))
            .or_insert_with(|| before.cloned());
    }
}

fn at_save<T: Clone>(changes: &BTreeMap<(u32, usize), T>, id: u32, r: usize, current: T) -> T {
    changes
        .range((id, r + 1)..=(id, usize::MAX))
        .next()
        .map_or(current, |(_, v)| v.clone())
}

// IDs are local to a single comparison. Interning compares full values,
// including ordered child graphs and sharing, never raw table numbers.
fn key<T: Eq + std::hash::Hash>(table: &mut HashMap<T, u32>, value: T) -> u32 {
    intern(table, value, table.len() as u32)
}
#[derive(Default)]
pub(super) struct Index {
    tables: Tables,
    operations: HashMap<Node, u32>,
    bodies: HashMap<(Region, Vec<u32>), u32>,
    body_rows: HashMap<Node, u32>,
    uses: HashMap<Vec<Use>, u32>,
    saved: HashMap<Saved, u32>,
}
// A source ID is the exact saved scope and its local row. The scope
// includes the original editable fields. They never break ties between
// unrelated occurrences in the structural comparison.
#[derive(PartialEq, Eq, Hash)]
struct Saved {
    region: Region,
    rows: Vec<u32>,
    fields: Vec<(Option<i32>, Option<Annotation>)>,
}
#[derive(PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Use {
    Yield,
    Operand(u32, u32, usize),
    Signal(usize, i32, u32),
}

#[derive(Default)]
struct Scope {
    body: u32,
    saved: u32,
    rows: Vec<u32>,
    order: Vec<u32>,
    occurrences: BTreeMap<u32, (u32, u32)>,
}
pub(super) struct Scopes<'a> {
    proposal: &'a Proposal,
    regions: Vec<Option<Scope>>,
    root: u32,
    // A prior revision contributes only actual live rows of the saved
    // scope. A region used as a child is never a prior model revision.
    roots: HashMap<(u32, usize), Option<u32>>,
}
// A model row takes its source from the first save that reached it.
// Walk shared chains only once, skipping active child and learning scopes.
fn prior_saves(p: &Proposal, live: &reachable::LiveIds, survivors: &BTreeSet<u32>) -> Vec<u32> {
    let mut seen = BTreeSet::new();
    let mut saves = Vec::new();
    let mut remaining = survivors.len();
    for (r, region) in p.regions.iter().enumerate().take(p.root() as usize) {
        if live.regions[r].is_some() {
            continue;
        }
        let mut needed = false;
        let mut stack = region.results.clone();
        while let Some(id) = stack.pop() {
            if seen.insert(id)
                && let Some(node) = p.nodes.get(id as usize)
            {
                if survivors.contains(&id) {
                    needed = true;
                    remaining -= 1;
                }
                stack.extend(&node.operands);
            }
        }
        if needed {
            saves.push(r as u32);
            if remaining == 0 {
                break;
            }
        }
    }
    saves
}

impl Index {
    pub(super) fn scopes<'a>(
        &mut self,
        b: &'a Builder,
        live: reachable::LiveIds,
        compact: &Proposal,
    ) -> Option<Scopes<'a>> {
        let p = &b.proposal;
        let mut unclaimed = local(p, p.root(), true)?
            .into_iter()
            .collect::<BTreeSet<_>>();
        let saves = prior_saves(p, &live, &unclaimed);
        // Reuse the live tables unless the source includes discarded siblings.
        let (mut graph, mut ids, active) = if saves.is_empty() {
            (
                Proposal {
                    dimensions: compact.dimensions.clone(),
                    types: compact.types.clone(),
                    ..Default::default()
                },
                live,
                None,
            )
        } else {
            let mut graph = p.clone();
            let ids =
                reachable::compact_with_roots(&mut graph, reachable::Order::Wire, &saves).ok()?;
            (graph, ids, Some(live.regions))
        };
        let (dims, types) = self.tables.resolve(&mut graph, Floors::Ignore)?;
        for id in ids.dims.iter_mut().flatten() {
            *id = dims[*id as usize];
        }
        for id in ids.types.iter_mut().flatten() {
            *id = types[*id as usize];
        }
        let mut result = Scopes {
            proposal: p,
            regions: Vec::new(),
            root: p.root(),
            roots: HashMap::new(),
        };
        for r in 0..p.regions.len() {
            if ids.regions[r].is_none() {
                result.regions.push(None);
                continue;
            }
            let active = active.as_ref().is_none_or(|a| a[r].is_some());
            let mut s = self.scope(b, r, &ids, &result.regions, active)?;
            if r as u32 == p.root() || saves.binary_search(&(r as u32)).is_ok() {
                for (row, &port) in s.rows.iter().enumerate() {
                    if !unclaimed.remove(&port) {
                        continue;
                    }
                    let source = result.roots.entry((s.saved, row)).or_insert(Some(port));
                    if *source != Some(port) {
                        *source = None;
                    }
                }
            }
            if !active {
                s.rows = Vec::new();
            }
            result.regions.push(Some(s));
        }
        Some(result)
    }

    fn scope(
        &mut self,
        b: &Builder,
        r: usize,
        types: &reachable::LiveIds,
        previous: &[Option<Scope>],
        active: bool,
    ) -> Option<Scope> {
        let p = &b.proposal;
        let rows = local(p, r as u32, false)?;
        let live = if r as u32 == p.root() && p.learning.is_some() {
            local(p, r as u32, true)?
        } else {
            rows.clone()
        };
        let mut region = p.regions[r].clone();
        for ty in &mut region.parameters {
            *ty = (*types.types.get(*ty as usize)?)?;
        }
        let mut positions = BTreeMap::new();
        let mut bindings = BTreeMap::new();
        let mut body = Vec::new();
        let mut saved_rows = Vec::new();
        let mut fields = Vec::new();
        for (position, &id) in live.iter().enumerate() {
            let mut n = p.nodes[id as usize].clone();
            let ty = n.r#type();
            n.r#type = Some((*types.types.get(ty as usize)?)?);
            if let Some(step) = n.flow.as_mut().and_then(|f| f.steps.as_mut()) {
                *step = (*types.dims.get(*step as usize)?)?;
            }
            let mut children = Vec::new();
            for target in &mut n.regions {
                let child = previous.get(*target as usize)?.as_ref()?;
                *target = child.body;
                if position < rows.len() {
                    children.push(child.saved);
                }
            }
            if active {
                let mut op = n.clone();
                for arg in &mut op.operands {
                    *arg = *bindings.get(arg)?;
                }
                bindings.insert(id, key(&mut self.operations, op));
            }
            if position < rows.len() {
                for arg in &mut n.operands {
                    *arg = *positions.get(arg)?;
                }
                positions.insert(id, position as u32);
                if active {
                    body.push(key(&mut self.body_rows, n.clone()));
                }
                n.regions = children;
                let original = at_save(
                    &b.history.nodes,
                    id,
                    r,
                    Editable {
                        role: n.role,
                        derivative: n.derivative,
                    },
                );
                n.role = original.role;
                n.derivative = original.derivative;
                saved_rows.push(key(&mut self.body_rows, n));
                let floor = at_save(&b.history.floors, ty, r, p.types[ty as usize].floor);
                let label = at_save(&b.history.labels, id, r, b.annotations.get(&id).cloned());
                fields.push((floor, label));
            }
        }
        for x in &mut region.results {
            *x = *positions.get(x)?;
        }
        let saved = key(
            &mut self.saved,
            Saved {
                region: region.clone(),
                rows: saved_rows,
                fields,
            },
        );
        if !active {
            return Some(Scope {
                saved,
                rows,
                ..Default::default()
            });
        }
        let mut uses = HashMap::<_, Vec<Use>>::new();
        for &id in &p.regions[r].results {
            uses.entry(id).or_default().push(Use::Yield);
        }
        if r as u32 == p.root()
            && let Some(l) = &p.learning
        {
            for (slot, s) in l.signals.iter().enumerate() {
                uses.entry(s.node()).or_default().push(Use::Signal(
                    slot,
                    s.kind() as i32,
                    s.port(),
                ));
            }
        }
        let body = key(&mut self.bodies, (region, body));
        let mut occurrences = BTreeMap::new();
        // Include every consumer and its operand slot, recursively out to
        // the results. Returning two peers doesn't establish their identity.
        for &id in live.iter().rev() {
            let mut edges = uses.remove(&id).unwrap_or_default();
            edges.sort_unstable();
            let context = key(&mut self.uses, edges);
            let op = bindings[&id];
            occurrences.insert(id, (op, context));
            for (slot, &arg) in p.nodes[id as usize].operands.iter().enumerate() {
                uses.entry(arg)
                    .or_default()
                    .push(Use::Operand(op, context, slot));
            }
        }
        Some(Scope {
            body,
            saved,
            rows,
            order: live,
            occurrences,
        })
    }
}

impl Scopes<'_> {
    pub(super) fn body(&self, region: u32) -> Option<u32> {
        Some(self.regions.get(region as usize)?.as_ref()?.body)
    }

    pub(super) fn corresponding(&self, other: &Self, i: u32, j: u32) -> (BTreeMap<u32, u32>, bool) {
        let (Some(a), Some(b)) = (&self.regions[i as usize], &other.regions[j as usize]) else {
            return (BTreeMap::new(), true);
        };
        let mut retained = BTreeMap::new();
        let mut reverse = BTreeSet::new();
        let mut reserve = |x, y| {
            if a.occurrences.contains_key(&x) && b.occurrences.contains_key(&y) {
                retained.insert(x, y);
                reverse.insert(y);
            }
        };
        if i == self.root && j == other.root {
            for (source, old) in &self.roots {
                if let (Some(x), Some(Some(y))) = (old, other.roots.get(source)) {
                    reserve(*x, *y);
                }
            }
        } else if a.saved == b.saved {
            for (&x, &y) in a.rows.iter().zip(&b.rows) {
                reserve(x, y);
            }
        }
        let mut ambiguous = false;
        // Reserve survivors before looking for unique structural pairs.
        // Every other many-to-many match requires a semantic recheck.
        let mut groups = BTreeMap::<_, (Vec<u32>, Vec<u32>)>::new();
        for (&x, &k) in &a.occurrences {
            if !retained.contains_key(&x) {
                groups.entry(k).or_default().0.push(x);
            }
        }
        for (&y, &k) in &b.occurrences {
            if !reverse.contains(&y) {
                groups.entry(k).or_default().1.push(y);
            }
        }
        for (xs, ys) in groups.into_values() {
            match (xs.as_slice(), ys.as_slice()) {
                ([x], [y]) => {
                    retained.insert(*x, *y);
                }
                _ => ambiguous = true,
            }
        }
        // Operation keys describe values. Also require the same individual
        // operands, including repeated uses and sharing across subgraphs.
        // Rejecting a candidate invalidates all users of that candidate.
        for &x in &a.order {
            if let Some(&y) = retained.get(&x) {
                let old = &self.proposal.nodes[x as usize].operands;
                let new = &other.proposal.nodes[y as usize].operands;
                if old.len() != new.len()
                    || old.iter().zip(new).any(|(u, v)| retained.get(u) != Some(v))
                {
                    retained.remove(&x);
                    ambiguous = true;
                }
            }
        }
        (retained, ambiguous)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_live_scopes_build_occurrences() {
        let mut b = Builder::default();
        let t = b.tensor(ElementType::F32, None, &[]);
        let x = b.input(t, 0);
        let mut chain = x;
        for _ in 0..384 {
            chain = b.op("neg", t, 0, &[chain]);
        }
        for _ in 0..384 {
            b.region(&[], &[chain]);
        }
        b.region(&[], &[x]);
        let start = std::time::Instant::now();
        assert!(!b.diff(&b).semantic);
        eprintln!("diff time {:?}", start.elapsed());
        let mut index = Index::default();
        let (_, scopes) = view(&b, &mut index).unwrap();
        let scopes = scopes.unwrap();
        assert_eq!(
            scopes
                .regions
                .iter()
                .flatten()
                .map(|s| s.occurrences.len())
                .sum::<usize>(),
            1
        );
        assert_eq!(index.operations.len(), 1);
    }
}
