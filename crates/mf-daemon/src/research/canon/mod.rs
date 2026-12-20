//! Exact identity for finite directed coloured designs. A refinement mark is
//! a hint for a later retry and never authorizes removing either design.
mod encoding;
mod search;
pub use encoding::{Connection, Node, Role};
pub(super) use search::refinement_mark;

pub(super) const LIMIT: usize = 20_000;

#[derive(Debug, Clone)]
pub struct Design {
    labels: Vec<Vec<u8>>,
    edges: Vec<(usize, usize)>,
    incoming: Vec<Vec<usize>>,
    outgoing: Vec<Vec<usize>>,
}

impl Design {
    /// Node numbers are zero-based. Repeated edges retain their multiplicity.
    pub fn new(colors: Vec<u32>, edges: Vec<(usize, usize)>) -> Result<Self, &'static str> {
        let labels = colors
            .into_iter()
            .map(|c| c.to_be_bytes().to_vec())
            .collect();
        Self::build(labels, edges)
    }

    fn build(labels: Vec<Vec<u8>>, mut edges: Vec<(usize, usize)>) -> Result<Self, &'static str> {
        let n = labels.len();
        let mut incoming = vec![vec![]; n];
        let mut outgoing = vec![vec![]; n];
        edges.sort_unstable();
        for &(a, b) in &edges {
            if a >= n || b >= n {
                return Err("Edge refers to an absent node. Supply both endpoints.");
            }
            incoming[b].push(a);
            outgoing[a].push(b);
        }
        Ok(Self {
            labels,
            edges,
            incoming,
            outgoing,
        })
    }

    fn mapped_edges(&self, map: &[usize]) -> Vec<(usize, usize)> {
        let mut edges: Vec<_> = self.edges.iter().map(|&(a, b)| (map[a], map[b])).collect();
        edges.sort_unstable();
        edges
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepLimit {
    pub possibly_equal: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Canonical {
    Decided(Vec<u8>),
    Undecided(StepLimit),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Comparison {
    /// Entry i gives the node in the second design corresponding to i.
    Mapping(Vec<usize>),
    Different,
    Undecided(StepLimit),
}

pub fn canonical(design: &Design) -> Canonical {
    canonical_with_limit(design, LIMIT)
}

pub(super) fn canonical_with_limit(design: &Design, limit: usize) -> Canonical {
    match search::run(design, limit) {
        Ok(leaf) => Canonical::Decided(leaf.bytes),
        Err(reason) => Canonical::Undecided(reason),
    }
}

pub fn same(a: &Design, b: &Design) -> Comparison {
    compare(a, b, LIMIT)
}

fn compare(a: &Design, b: &Design, limit: usize) -> Comparison {
    if a.labels.len() != b.labels.len() || a.edges.len() != b.edges.len() {
        return Comparison::Different;
    }
    let left = match search::run(a, limit) {
        Ok(x) => x,
        Err(reason) => return Comparison::Undecided(reason),
    };
    let right = match search::run(b, limit) {
        Ok(x) => x,
        Err(reason) => return Comparison::Undecided(reason),
    };
    if left.bytes != right.bytes {
        return Comparison::Different;
    }
    checked_mapping(a, b, left.onto(&right))
}

fn checked_mapping(a: &Design, b: &Design, map: Vec<usize>) -> Comparison {
    if verify_mapping(a, b, &map) {
        Comparison::Mapping(map)
    } else {
        Comparison::Different
    }
}

// Tests observe the verifier at its boundary without changing its result.
// Each test thread measures only the calls it made.
#[cfg(test)]
std::thread_local! {
    pub(super) static MAPPING_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Check the proposed bijection directly against the original labels and edge
/// multiset. This check needs no canonical form, refinement or search state.
pub fn verify_mapping(a: &Design, b: &Design, map: &[usize]) -> bool {
    #[cfg(test)]
    MAPPING_CHECKS.set(MAPPING_CHECKS.get() + 1);
    let n = a.labels.len();
    if b.labels.len() != n || map.len() != n || a.edges.len() != b.edges.len() {
        return false;
    }
    let mut used = vec![false; n];
    for (i, &j) in map.iter().enumerate() {
        if j >= n || used[j] || a.labels[i] != b.labels[j] {
            return false;
        }
        used[j] = true;
    }
    let mut mapped = Vec::with_capacity(a.edges.len());
    for &(from, to) in &a.edges {
        mapped.push((map[from], map[to]));
    }
    mapped.sort_unstable();
    mapped == b.edges
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod oracle;
