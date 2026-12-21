//! Number the submitted definitions before any primal interning.
use super::{Port, Proposal};
use std::collections::HashSet;

/// Closed region in first-visit order, local definition, result port.
pub type Position = (u32, u32, u32);

pub(super) fn visit(p: &Proposal, mut emit: impl FnMut(Port, Position)) {
    enum Visit {
        Region(u32),
        Node(u32, u32),
    }
    use Visit::*;
    let mut stack = Vec::new();
    if let Some(l) = &p.learning {
        stack.extend(l.updates.iter().rev().filter_map(|u| u.rule.map(Region)));
        stack.extend(l.objective.map(Region));
        stack.extend(l.model.map(Region));
    }
    stack.extend(p.root.map(Region));

    let mut regions = HashSet::new();
    let mut definitions = Vec::new();
    while let Some(item) = stack.pop() {
        match item {
            Region(id) => {
                let Some(body) = p.regions.get(id as usize) else {
                    continue;
                };
                if !regions.insert(id) {
                    continue;
                }
                let region = definitions.len() as u32;
                definitions.push(HashSet::new());
                // Results include terminal control and effect ports. Extra
                // model roots follow the signature in declaration order.
                if let Some(l) = &p.learning
                    && Some(id) == l.model.or(p.root)
                {
                    stack.extend(
                        l.signals
                            .iter()
                            .rev()
                            .filter_map(|s| s.node.map(|n| Node(region, n))),
                    );
                }
                stack.extend(body.results.iter().rev().map(|&n| Node(region, n)));
            }
            Node(region, id) => {
                let Some(node) = p.nodes.get(id as usize) else {
                    continue;
                };
                let local = &mut definitions[region as usize];
                let index = local.len() as u32;
                if !local.insert(id) {
                    continue;
                }
                // A builder Port names one result. Tuple projections are
                // themselves definitions in the submitted graph.
                emit(Port(id), (region, index, 0));
                stack.extend(node.regions.iter().rev().copied().map(Region));
                stack.extend(node.operands.iter().rev().map(|&n| Node(region, n)));
            }
        }
    }
}
