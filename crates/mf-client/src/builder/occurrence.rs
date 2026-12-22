//! Number the submitted definitions before any primal interning.
use super::{Annotation, Builder, Node, Proposal, Region, Role, RoleKind, reachable};
use std::collections::{BTreeMap, HashMap, hash_map::Entry};

/// Closed region in first-visit order, local definition, result port.
pub type Position = (u32, u32, u32);

fn intern<T: Eq + std::hash::Hash>(table: &mut HashMap<T, u32>, key: T) -> u32 {
    let next = table.len() as u32;
    *table.entry(key).or_insert(next)
}

// A copied signature may use different type and dimension handles. The
// compacted tables are in dependency order. Keep all attributes and floors.
fn normalize(p: &mut Proposal) {
    let mut dims = HashMap::new();
    let mut dim_ids = Vec::new();
    for mut d in std::mem::take(&mut p.dimensions) {
        for id in d.left.iter_mut().chain(&mut d.right) {
            *id = dim_ids[*id as usize];
        }
        dim_ids.push(intern(&mut dims, d));
    }
    let mut types = HashMap::new();
    let mut type_ids = Vec::new();
    for mut ty in std::mem::take(&mut p.types) {
        for id in &mut ty.dimensions {
            *id = dim_ids[*id as usize];
        }
        for id in &mut ty.parts {
            *id = type_ids[*id as usize];
        }
        type_ids.push(intern(&mut types, ty));
    }
    // AIR defaults to Value. Only the exact default may be omitted (3541).
    let value = Role {
        kind: Some(RoleKind::Value as i32),
        ..Default::default()
    };
    for n in &mut p.nodes {
        if n.role.as_ref() == Some(&value) {
            n.role = None;
        }
        n.r#type = Some(type_ids[n.r#type() as usize]);
        if let Some(id) = n.flow.as_mut().and_then(|f| f.steps.as_mut()) {
            *id = dim_ids[*id as usize];
        }
    }
    for r in &mut p.regions {
        for id in &mut r.parameters {
            *id = type_ids[*id as usize];
        }
    }
}

#[derive(Default)]
struct Body {
    local: HashMap<u32, u32>,
    rows: Vec<u32>,
    class: Option<u32>,
    uses: u32,
}

// Like AIR's learning table, intern the ordered local definitions together
// with their signature, yield references and already interned child bodies.
// Every call still occupies its own local position (§53.7, lines 3698–3702).
fn content(p: &Proposal, bodies: &HashMap<u32, Body>, id: u32) -> Option<(Region, Vec<Node>)> {
    let body = &bodies[&id];
    let mut region = p.regions[id as usize].clone();
    for result in &mut region.results {
        *result = body.local[result];
    }
    let mut nodes = Vec::with_capacity(body.rows.len());
    for &at in &body.rows {
        let mut node = p.nodes[at as usize].clone();
        for arg in &mut node.operands {
            *arg = body.local[arg];
        }
        for child in &mut node.regions {
            *child = bodies[child].class?;
        }
        // The contract of a slot belongs to its use, not to the content (3737).
        if let Some(role) = &mut node.role {
            role.class = None;
            role.writing_port = None;
            role.writing_axis = None;
            role.writing = None;
        }
        nodes.push(node);
    }
    Some((region, nodes))
}

pub(super) fn annotations(b: &Builder) -> Option<BTreeMap<Position, &Annotation>> {
    enum Visit {
        Open(u32),
        Node(u32, u32),
        Close(u32),
    }
    use Visit::*;
    let mut p = b.proposal.clone();
    let sources = reachable::compact(&mut p, reachable::Unread::Ignore).ok()?;
    normalize(&mut p);
    let mut stack = Vec::new();
    if let Some(l) = &p.learning {
        stack.extend(l.updates.iter().rev().filter_map(|u| u.rule.map(Open)));
        stack.extend(l.objective.map(Open));
        // The learning model names the same root, not a second call.
        stack.extend(l.model.filter(|&r| Some(r) != p.root).map(Open));
    }
    stack.extend(p.root.map(Open));

    let mut bodies = HashMap::new();
    let mut classes = HashMap::new();
    let mut preorder = Vec::new();
    while let Some(item) = stack.pop() {
        match item {
            Open(id) => {
                let body = bodies.entry(id).or_insert_with(Body::default);
                body.uses += 1;
                if body.uses > 1 {
                    continue;
                }
                preorder.push(id);
                stack.push(Close(id));
                if let Some(l) = &p.learning
                    && Some(id) == l.model.or(p.root)
                {
                    stack.extend(l.signals.iter().rev().map(|s| Node(id, s.node())));
                }
                stack.extend(
                    p.regions[id as usize]
                        .results
                        .iter()
                        .rev()
                        .map(|&n| Node(id, n)),
                );
            }
            Node(region, id) => {
                let body = bodies.get_mut(&region)?;
                let Entry::Vacant(entry) = body.local.entry(id) else {
                    continue;
                };
                entry.insert(body.rows.len() as u32);
                body.rows.push(id);
                let node = &p.nodes[id as usize];
                stack.extend(node.regions.iter().rev().copied().map(Open));
                stack.extend(node.operands.iter().rev().map(|&n| Node(region, n)));
            }
            Close(id) => {
                let key = content(&p, &bodies, id)?;
                bodies.get_mut(&id)?.class = Some(intern(&mut classes, key));
            }
        }
    }

    let mut labels = BTreeMap::new();
    let mut positions = HashMap::new();
    // Reserve conflict positions by canonical body, then local definition.
    // Count ordered uses even when callers reuse a single source body, so
    // copying that body cannot shift another owner's labels (3698–3702).
    let mut offsets = vec![0; classes.len()];
    for id in &preorder {
        let region = intern(&mut positions, bodies[id].class?);
        offsets[region as usize] += bodies[id].uses;
    }
    let mut start = classes.len() as u32;
    for count in &mut offsets {
        let end = start + (*count - 1);
        *count = start;
        start = end;
    }
    let mut conflicts = std::collections::HashSet::new();
    for id in preorder {
        let body = &bodies[&id];
        let region = positions[&body.class?];
        let mut separate = Vec::new();
        for (local, &row) in body.rows.iter().enumerate() {
            let Some(label) = b.source_labels.get(&sources[row as usize]) else {
                continue;
            };
            let pos = (region, local as u32, 0);
            // Labels on any copy refer to the same definition. Keep conflicting
            // source labels after the canonical table, outside semantics (3541).
            if labels.get(&pos).is_some_and(|&old| old != label) {
                separate.push((pos.1, label));
            } else {
                labels.insert(pos, label);
            }
        }
        if !separate.is_empty() && conflicts.insert((region, separate.clone())) {
            let extra = &mut offsets[region as usize];
            for (local, label) in separate {
                labels.insert((*extra, local, 0), label);
            }
            *extra += 1;
        }
    }
    Some(labels)
}
