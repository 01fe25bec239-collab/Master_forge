//! Number the tables of a draft again without changing any ordered port or
//! sharing. Unused types, dimensions and regions stay behind. A node that nobody
//! reads goes along, since only the registry can tell whether it may be dropped.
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
    fn compact<T: Default>(&mut self, rows: &mut Vec<T>) {
        // Construction order preserves the backward-only type and dimension references.
        self.visits.sort_unstable();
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

/// The draft handles of the submitted nodes.
pub(super) struct Kept {
    /// In compact node order.
    pub nodes: Vec<u32>,
    /// Only those that the design or its learning record reads, in no order.
    pub read: Vec<u32>,
    /// One of those has an explicit derivative.
    pub derived: bool,
}
pub(super) fn compact(p: &mut Proposal) -> Result<Kept, DraftError> {
    let mut nodes = Keep::new(p.nodes.len());
    let mut regions = Keep::new(p.regions.len());
    let mut types = Keep::new(p.types.len());
    let mut dims = Keep::new(p.dimensions.len());
    let mut stack = vec![(true, p.root.ok_or(Reason::Missing)?)];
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
    let (mut read, mut derived) = (vec![], false);
    for unread in [false, true] {
        if unread {
            // Lines 3401, 3409, 3510. Check before remapping, with all declared
            // learning roots already marked. Used rows retain their original encoding.
            let lengths = std::cell::LazyCell::new(|| pruning::closed_lengths(&p.dimensions));
            let open = |&i: &u32| !matches!(lengths.get(i as usize), Some(Some(1..)));
            for (node, live) in p.nodes.iter().zip(&nodes.remap) {
                if live.is_none() && pruning::can_fail(p, node, open) {
                    return Err(DraftError::Mandatory);
                }
            }
            read = nodes.visits.clone();
            derived = read
                .iter()
                .any(|&i| p.nodes[i as usize].derivative.is_some());
            stack.extend((0..p.nodes.len() as u32).map(|i| (false, i)));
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
    }
    let mut next = 0;
    while let Some(&i) = types.visits.get(next) {
        next += 1;
        let t = &p.types[i as usize];
        for &j in &t.parts {
            if j >= i {
                return Err(Reason::Malformed.into());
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
                return Err(Reason::Malformed.into());
            }
            dims.mark(j)?;
        }
    }
    nodes.compact(&mut p.nodes);
    regions.compact(&mut p.regions);
    types.compact(&mut p.types);
    dims.compact(&mut p.dimensions);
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
    Ok(Kept {
        nodes: nodes.visits,
        read,
        derived,
    })
}
