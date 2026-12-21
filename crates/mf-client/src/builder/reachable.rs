//! Discard scratch expressions without changing any ordered port or sharing.
use super::*;

#[derive(Default)]
struct Keep {
    remap: Vec<Option<u32>>,
    visits: Vec<u32>,
}
impl Keep {
    fn new(n: usize) -> Self {
        Self {
            remap: vec![None; n],
            visits: vec![],
        }
    }
    fn mark(&mut self, id: u32) -> Result<bool, Reason> {
        let mark = self.remap.get_mut(id as usize).ok_or(Reason::Malformed)?;
        if mark.is_some() {
            return Ok(false);
        }
        *mark = Some(self.visits.len() as u32);
        self.visits.push(id);
        Ok(true)
    }
    fn compact<T: Default>(&mut self, rows: &mut Vec<T>, order: Order) {
        if matches!(order, Order::Wire) {
            // Construction order preserves the backward-only type and dimension references.
            self.visits.sort_unstable();
        }
        *rows = self
            .visits
            .iter()
            .enumerate()
            .map(|(new, &old)| {
                self.remap[old as usize] = Some(new as u32);
                std::mem::take(&mut rows[old as usize])
            })
            .collect()
    }
    fn rewrite(&self, id: &mut u32) -> Result<(), Reason> {
        *id = self
            .remap
            .get(*id as usize)
            .copied()
            .flatten()
            .ok_or(Reason::Malformed)?;
        Ok(())
    }
}

pub(super) struct LiveIds {
    pub regions: Vec<Option<u32>>,
    pub types: Vec<Option<u32>>,
    pub dims: Vec<Option<u32>>,
}

#[derive(Clone, Copy)]
pub(super) enum Order {
    Wire,
    // For internal comparison only: assign IDs by first encounter from
    // ordered roots and ports, independently of scratch allocation order.
    Comparison,
}
pub(super) fn compact(p: &mut Proposal, order: Order) -> Result<LiveIds, Reason> {
    compact_with_roots(p, order, &[])
}

pub(super) fn compact_with_roots(
    p: &mut Proposal,
    order: Order,
    roots: &[u32],
) -> Result<LiveIds, Reason> {
    let mut nodes = Keep::new(p.nodes.len());
    let mut regions = Keep::new(p.regions.len());
    let mut types = Keep::new(p.types.len());
    let mut dims = Keep::new(p.dimensions.len());
    let mut stack = vec![(true, p.root.ok_or(Reason::Missing)?)];
    stack.extend(roots.iter().map(|&r| (true, r)));
    if let Some(l) = &p.learning {
        stack.extend(
            l.model
                .into_iter()
                .chain(l.objective)
                .chain(l.updates.iter().filter_map(|u| u.rule))
                .map(|r| (true, r)),
        );
        stack.extend(l.signals.iter().map(|s| (false, s.node())));
        for t in l
            .signals
            .iter()
            .map(Signal::r#type)
            .chain(l.contexts.iter().map(Context::r#type))
        {
            types.mark(t)?;
        }
    }
    while let Some((region, i)) = stack.pop() {
        if region {
            if !regions.mark(i)? {
                continue;
            }
            let r = &p.regions[i as usize];
            for &t in &r.parameters {
                types.mark(t)?;
            }
            stack.extend(r.results.iter().rev().map(|&j| (false, j)));
        } else {
            if !nodes.mark(i)? {
                continue;
            }
            let n = &p.nodes[i as usize];
            types.mark(n.r#type())?;
            if let Some(d) = n.flow.as_ref().and_then(|f| f.steps) {
                dims.mark(d)?;
            }
            stack.extend(n.regions.iter().rev().map(|&j| (true, j)));
            stack.extend(n.operands.iter().rev().map(|&j| (false, j)));
        }
    }
    let mut next = 0;
    while let Some(&i) = types.visits.get(next) {
        next += 1;
        let t = &p.types[i as usize];
        for &j in &t.parts {
            if j >= i {
                return Err(Reason::Malformed);
            }
            types.mark(j)?;
        }
        for &d in &t.dimensions {
            dims.mark(d)?;
        }
    }
    next = 0;
    while let Some(&i) = dims.visits.get(next) {
        next += 1;
        let d = &p.dimensions[i as usize];
        for j in d.left.into_iter().chain(d.right) {
            if j >= i {
                return Err(Reason::Malformed);
            }
            dims.mark(j)?;
        }
    }
    nodes.compact(&mut p.nodes, order);
    regions.compact(&mut p.regions, order);
    types.compact(&mut p.types, order);
    dims.compact(&mut p.dimensions, order);
    for d in &mut p.dimensions {
        for i in d.left.iter_mut().chain(&mut d.right) {
            dims.rewrite(i)?
        }
    }
    for t in &mut p.types {
        for i in &mut t.parts {
            types.rewrite(i)?
        }
        for i in &mut t.dimensions {
            dims.rewrite(i)?
        }
    }
    for n in &mut p.nodes {
        for i in &mut n.operands {
            nodes.rewrite(i)?
        }
        for i in &mut n.regions {
            regions.rewrite(i)?
        }
        types.rewrite(n.r#type.as_mut().ok_or(Reason::Missing)?)?;
        if let Some(i) = n.flow.as_mut().and_then(|f| f.steps.as_mut()) {
            dims.rewrite(i)?
        }
    }
    for r in &mut p.regions {
        for i in &mut r.parameters {
            types.rewrite(i)?
        }
        for i in &mut r.results {
            nodes.rewrite(i)?
        }
    }
    regions.rewrite(p.root.as_mut().ok_or(Reason::Missing)?)?;
    if let Some(l) = &mut p.learning {
        for r in l
            .model
            .iter_mut()
            .chain(&mut l.objective)
            .chain(l.updates.iter_mut().filter_map(|u| u.rule.as_mut()))
        {
            regions.rewrite(r)?
        }
        for s in &mut l.signals {
            nodes.rewrite(s.node.as_mut().ok_or(Reason::Missing)?)?;
            types.rewrite(s.r#type.as_mut().ok_or(Reason::Missing)?)?;
        }
        for c in &mut l.contexts {
            types.rewrite(c.r#type.as_mut().ok_or(Reason::Missing)?)?
        }
    }
    Ok(LiveIds {
        regions: regions.remap,
        types: types.remap,
        dims: dims.remap,
    })
}
