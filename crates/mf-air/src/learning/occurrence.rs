//! Local SSA numbering before interning (§53.7, lines 3698–3702).
use super::*;

#[derive(Default)]
pub(super) struct Occurrences {
    // Source rows are lookup keys only. Emit local indices and result ports.
    pub regions: BTreeMap<usize, BTreeMap<usize, usize>>,
    pub preorder: Vec<usize>,
    pub postorder: Vec<usize>,
}

impl Body<'_> {
    pub(super) fn occurrences(self) -> Result<Occurrences, Error> {
        let mut map = Occurrences::default();
        let mut stack = vec![(self.root, self.root, false)];
        while let Some((owner, at, finished)) = stack.pop() {
            if finished {
                map.postorder.push(at);
                continue;
            }
            let row = self.graph.rows().get(at).ok_or(WIRING)?;
            if owner == at {
                let std::collections::btree_map::Entry::Vacant(entry) = map.regions.entry(owner)
                else {
                    continue;
                };
                entry.insert(BTreeMap::new());
                map.preorder.push(owner);
            } else {
                let local = map.regions.get_mut(&owner).ok_or(WIRING)?;
                let next = local.len();
                let std::collections::btree_map::Entry::Vacant(entry) = local.entry(at) else {
                    continue;
                };
                entry.insert(next);
            }
            // LIFO: signature roots (including terminal effects) and operands
            // precede child bodies. A reused body has one table per region.
            let (children, args) = row.links.split_at_checked(row.regions).ok_or(WIRING)?;
            stack.push((owner, at, true));
            stack.extend(children.iter().rev().map(|&r| (r, r, false)));
            stack.extend(args.iter().rev().map(|&i| (owner, i, false)));
        }
        Ok(map)
    }
}
