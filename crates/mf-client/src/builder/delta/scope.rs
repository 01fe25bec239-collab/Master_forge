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
    floors: BTreeMap<(u32, usize), Option<i32>>,
    labels: BTreeMap<(u32, usize), Option<Annotation>>,
}
impl History {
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
    dims: HashMap<Dimension, u32>,
    types: HashMap<ValueType, u32>,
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
    body: u32,
    children: Vec<u32>,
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
    occurrences: BTreeMap<u32, (u32, u32)>,
}
pub(super) struct Scopes {
    regions: Vec<Option<Scope>>,
    root: u32,
    // A prior revision contributes only actual live rows of the saved
    // scope. A region used as a child is never a prior model revision.
    roots: HashMap<(u32, usize), Option<u32>>,
}
struct Types {
    dims: Vec<Option<u32>>,
    types: Vec<Option<u32>>,
}

impl Index {
    fn types(&mut self, p: &Proposal) -> Types {
        let mut dims: Vec<Option<u32>> = Vec::new();
        for mut d in p.dimensions.clone() {
            let id = (|| {
                for part in d.left.iter_mut().chain(&mut d.right) {
                    *part = (*dims.get(*part as usize)?)?;
                }
                Some(key(&mut self.dims, d))
            })();
            dims.push(id);
        }
        let mut types: Vec<Option<u32>> = Vec::new();
        for mut t in p.types.clone() {
            let id = (|| {
                t.floor = None;
                for d in &mut t.dimensions {
                    *d = (*dims.get(*d as usize)?)?;
                }
                for part in &mut t.parts {
                    *part = (*types.get(*part as usize)?)?;
                }
                Some(key(&mut self.types, t))
            })();
            types.push(id);
        }
        Types { dims, types }
    }

    pub(super) fn scopes(&mut self, b: &Builder, live: &reachable::LiveIds) -> Scopes {
        let p = &b.proposal;
        let types = self.types(p);
        let children = p
            .nodes
            .iter()
            .zip(&live.nodes)
            .filter(|(_, id)| id.is_some())
            .flat_map(|(n, _)| n.regions.iter().copied())
            .chain(p.learning.iter().flat_map(|l| {
                l.objective
                    .into_iter()
                    .chain(l.updates.iter().map(Update::rule))
            }))
            .collect::<BTreeSet<_>>();
        let mut result = Scopes {
            regions: Vec::new(),
            root: p.root(),
            roots: HashMap::new(),
        };
        // A later save may move an existing row, but cannot assign it a
        // second source identity. Only its first live declaration binds it.
        let mut unclaimed = local(p, p.root(), true)
            .unwrap_or_default()
            .into_iter()
            .collect::<BTreeSet<_>>();
        for r in 0..p.regions.len() {
            let scope = self.scope(b, r, &types, &result.regions);
            if let Some(s) = &scope
                && (r as u32 == p.root() || !children.contains(&(r as u32)))
            {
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
            result.regions.push(scope);
        }
        result
    }

    fn scope(
        &mut self,
        b: &Builder,
        r: usize,
        types: &Types,
        previous: &[Option<Scope>],
    ) -> Option<Scope> {
        let p = &b.proposal;
        let rows = local(p, r as u32, false)?;
        let live = if r as u32 == p.root() && p.learning.is_some() {
            local(p, r as u32, true)?
        } else {
            rows.clone()
        };
        let mut region = p.regions[r].clone();
        let mut uses = HashMap::<_, Vec<Use>>::new();
        for &id in &region.results {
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
        for ty in &mut region.parameters {
            *ty = (*types.types.get(*ty as usize)?)?;
        }
        let mut positions = BTreeMap::new();
        let mut bindings = BTreeMap::new();
        let mut body = Vec::new();
        let mut children = Vec::new();
        let mut fields = Vec::new();
        for (position, &id) in live.iter().enumerate() {
            let mut n = p.nodes[id as usize].clone();
            let ty = n.r#type();
            n.r#type = Some((*types.types.get(ty as usize)?)?);
            if let Some(step) = n.flow.as_mut().and_then(|f| f.steps.as_mut()) {
                *step = (*types.dims.get(*step as usize)?)?;
            }
            for target in &mut n.regions {
                let child = previous.get(*target as usize)?.as_ref()?;
                *target = child.body;
                if position < rows.len() {
                    children.push(child.saved);
                }
            }
            let mut op = n.clone();
            for arg in &mut op.operands {
                *arg = *bindings.get(arg)?;
            }
            bindings.insert(id, key(&mut self.operations, op));
            if position < rows.len() {
                for arg in &mut n.operands {
                    *arg = *positions.get(arg)?;
                }
                positions.insert(id, position as u32);
                body.push(key(&mut self.body_rows, n));
                let floor = at_save(&b.history.floors, ty, r, p.types[ty as usize].floor);
                let label = at_save(&b.history.labels, id, r, b.annotations.get(&id).cloned());
                fields.push((floor, label));
            }
        }
        for x in &mut region.results {
            *x = *positions.get(x)?;
        }
        let body = key(&mut self.bodies, (region, body));
        let saved = key(
            &mut self.saved,
            Saved {
                body,
                children,
                fields,
            },
        );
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
            occurrences,
        })
    }
}

impl Scopes {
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
                ([], _) | (_, []) => (),
                _ => ambiguous = true,
            }
        }
        (retained, ambiguous)
    }
}
