//! Discard scratch expressions without changing any ordered port or sharing.
use super::*;

#[derive(Default)]
struct Keep(Vec<Option<u32>>);
impl Keep {
    fn new(n: usize) -> Self {
        Self(vec![None; n])
    }
    fn mark(&mut self, id: u32) -> Result<bool, Reason> {
        Ok(self
            .0
            .get_mut(id as usize)
            .ok_or(Reason::Malformed)?
            .replace(0)
            .is_none())
    }
    fn compact<T>(&mut self, rows: &mut Vec<T>) {
        let mut i = 0;
        let mut marks = self.0.iter_mut();
        rows.retain(|_| {
            if let Some(idx) = marks.next().expect("one mark per row") {
                *idx = i;
                i += 1;
                true
            } else {
                false
            }
        })
    }
    fn rewrite(&self, id: &mut u32) -> Result<(), Reason> {
        *id = self
            .0
            .get(*id as usize)
            .copied()
            .flatten()
            .ok_or(Reason::Malformed)?;
        Ok(())
    }
}

pub(super) fn compact(p: &mut Proposal) -> Result<(), Reason> {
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
            stack.extend(r.results.iter().map(|&j| (false, j)));
        } else {
            if !nodes.mark(i)? {
                continue;
            }
            let n = &p.nodes[i as usize];
            types.mark(n.r#type())?;
            if let Some(d) = n.flow.as_ref().and_then(|f| f.steps) {
                dims.mark(d)?;
            }
            stack.extend(n.regions.iter().map(|&j| (true, j)));
            stack.extend(n.operands.iter().map(|&j| (false, j)));
        }
    }
    for (i, t) in p.types.iter().enumerate().rev() {
        if types.0[i].is_some() {
            for &j in &t.parts {
                if j as usize >= i {
                    return Err(Reason::Malformed);
                }
                types.mark(j)?;
            }
            for &d in &t.dimensions {
                dims.mark(d)?;
            }
        }
    }
    for (i, d) in p.dimensions.iter().enumerate().rev() {
        if dims.0[i].is_some() {
            for j in d.left.into_iter().chain(d.right) {
                if j as usize >= i {
                    return Err(Reason::Malformed);
                }
                dims.mark(j)?;
            }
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
    Ok(())
}
