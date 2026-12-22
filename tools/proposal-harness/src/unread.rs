//! Where the unread nodes of a proposal are judged. A design has several graphs,
//! one for the model, the objective and each update. Next to the wrong graph, a
//! node in use would look like one that nobody reads.
use crate::Refusal;
use crate::build::{Part, Place, Tables, cycle};
use mf_wire::record::Proposal;
use std::collections::BTreeMap;

/// A set of parts, one bit for each.
type Set = Vec<u64>;
fn each(a: &mut Set, b: &Set, f: fn(u64, u64) -> u64) {
    a.iter_mut().zip(b).for_each(|(a, b)| *a = f(*a, *b))
}
fn first(set: &Set) -> Option<Set> {
    let at = set.iter().position(|&word| word != 0)?;
    let mut one = vec![0; set.len()];
    one[at] = 1 << set[at].trailing_zeros();
    Some(one)
}

/// The unread nodes of each part in dependency order. A node belongs to one
/// part that has all it reads. If no part has, it belongs to each that has some
/// of it.
pub(crate) fn places(
    p: &Proposal,
    parts: &[&Part],
    t: &mut Tables,
) -> Result<Vec<Vec<u32>>, Refusal> {
    let mut order = vec![];
    let mut open = BTreeMap::new();
    // Only the operation that runs its region reads such a node.
    let mut inner = vec![false; p.nodes.len()];
    let loose: Vec<u32> = (0..)
        .zip(&t.nodes)
        .filter(|(_, used)| !**used)
        .map(|(n, _)| n)
        .collect();
    for &n in &loose {
        let mut stack = vec![(Place::Node(n), 0)];
        while let Some((place, next)) = stack.pop() {
            if next == 0 {
                if t.used(place)? {
                    continue;
                }
                match open.insert(place, true) {
                    None => (),
                    Some(true) => return cycle(place),
                    Some(false) => {
                        open.insert(place, false);
                        continue;
                    }
                }
            }
            if let Some(child) = place.link(p, next) {
                if let (Place::Region(_), Place::Node(n)) = (place, child)
                    && let Some(inner) = inner.get_mut(n as usize)
                {
                    *inner = true
                }
                stack.push((place, next + 1));
                stack.push((child, 0));
                continue;
            }
            open.insert(place, false);
            if let Place::Node(n) = place {
                order.push(n)
            }
        }
    }
    let none: Set = vec![0; parts.len().div_ceil(64)];
    let mut every = none.clone();
    // The parts that have a node with all that it reads.
    let mut whole: BTreeMap<u32, Set> = BTreeMap::new();
    for (i, part) in parts.iter().enumerate() {
        every[i / 64] |= 1 << (i % 64);
        for &n in part.nodes.keys() {
            whole.entry(n).or_insert_with(|| none.clone())[i / 64] |= 1 << (i % 64)
        }
    }
    for &n in &order {
        let mut set = every.clone();
        for o in &p.nodes[n as usize].operands {
            each(&mut set, &whole[o], |a, b| a & b)
        }
        whole.insert(n, set);
    }
    // Readers first: what a node reads stands in the same part.
    let mut place: BTreeMap<u32, Set> = BTreeMap::new();
    for &n in order.iter().rev() {
        let operands = &p.nodes[n as usize].operands;
        let set = match (place.get(&n), first(&whole[&n])) {
            (Some(set), _) => set.clone(),
            (None, Some(_)) if inner[n as usize] => {
                operands.iter().for_each(|&o| inner[o as usize] = true);
                continue;
            }
            (None, Some(one)) => one,
            (None, None) => continue,
        };
        for o in operands.iter().filter(|&&o| !t.nodes[o as usize]) {
            each(
                place.entry(*o).or_insert_with(|| none.clone()),
                &set,
                |a, b| a | b,
            )
        }
        place.insert(n, set);
    }
    let mut lists = vec![vec![]; parts.len()];
    for &n in &order {
        if first(&whole[&n]).is_none() {
            let (mut all, mut some) = (every.clone(), none.clone());
            for o in &p.nodes[n as usize].operands {
                let used = t.nodes[*o as usize];
                let set = if used { whole.get(o) } else { place.get(o) };
                let set = set.unwrap_or(&none);
                each(&mut all, set, |a, b| a & b);
                each(&mut some, set, |a, b| a | b);
            }
            place.insert(n, first(&all).unwrap_or(some));
        }
        let Some(set) = place.get(&n) else { continue };
        for (i, list) in lists.iter_mut().enumerate() {
            if set[i / 64] >> (i % 64) & 1 == 1 {
                list.push(n)
            }
        }
    }
    Ok(lists)
}
