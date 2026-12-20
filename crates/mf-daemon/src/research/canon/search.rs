//! Individualization and refinement. Cell IDs are offsets in the sorted
//! partition. At a discrete leaf they are the permutation itself.
use super::{Design, StepLimit};

#[derive(Clone)]
pub(super) struct Leaf {
    pub bytes: Vec<u8>,
    order: Vec<usize>,
    path: Vec<usize>,
}

impl Leaf {
    pub fn onto(&self, other: &Self) -> Vec<usize> {
        let mut inverse = vec![0; other.order.len()];
        for (i, &v) in other.order.iter().enumerate() {
            inverse[v] = i;
        }
        self.order.iter().map(|&v| inverse[v]).collect()
    }
}

fn refine(g: &Design, cell: &mut Vec<usize>) {
    let n = cell.len();
    let mut keys: Vec<(Vec<usize>, usize)> = (0..n).map(|i| (vec![], i)).collect();
    loop {
        for (key, v) in &mut keys {
            key.clear();
            key.push(cell[*v]);
            key.extend(g.outgoing[*v].iter().map(|&j| cell[j]));
            key[1..].sort_unstable();
            key.push(usize::MAX);
            let start = key.len();
            key.extend(g.incoming[*v].iter().map(|&j| cell[j]));
            key[start..].sort_unstable();
        }
        keys.sort_unstable();
        let mut next = vec![0; n];
        let mut start = 0;
        for i in 0..n {
            if i == 0 || keys[i - 1].0 != keys[i].0 {
                start = i;
            }
            next[keys[i].1] = start;
        }
        if next == *cell {
            break;
        }
        *cell = next;
    }
}

// Writes either a discrete form or a coarse quotient. Prefix and lengths
// keep different versions, labels, cell sizes and edge lists disjoint.
fn write(g: &Design, cell: &[usize], version: u8) -> Vec<u8> {
    let mut bytes = vec![version];
    let mut nodes: Vec<_> = (0..cell.len()).collect();
    nodes.sort_unstable_by_key(|&i| cell[i]);
    let word = |n: usize| (n as u64).to_be_bytes();
    bytes.extend(word(nodes.len()));
    for i in nodes {
        bytes.extend(word(cell[i]));
        bytes.extend(word(g.labels[i].len()));
        bytes.extend(&g.labels[i]);
    }
    bytes.extend(word(g.edges.len()));
    for (a, b) in g.mapped_edges(cell) {
        bytes.extend(word(a));
        bytes.extend(word(b));
    }
    bytes
}

struct Frame {
    cell: Vec<usize>,
    tied: Vec<usize>,
    cursor: usize,
    seen: usize,
    parent: Vec<usize>,
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while i != parent[i] {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

impl Frame {
    fn new(cell: &[usize]) -> Option<Self> {
        let n = cell.len();
        let mut sizes = vec![0; n];
        for &id in cell {
            sizes[id] += 1;
        }
        let (_, id) = (0..n)
            .filter(|&i| sizes[i] > 1)
            .map(|i| (sizes[i], i))
            .min()?;
        let tied = (0..n).filter(|&v| cell[v] == id).collect();
        Some(Self {
            cell: cell.to_vec(),
            tied,
            cursor: 0,
            seen: 0,
            parent: (0..n).collect(),
        })
    }

    fn child(
        &mut self,
        g: &Design,
        path: &[usize],
        sym: &[Vec<usize>],
    ) -> Option<(usize, Vec<usize>)> {
        // Only symmetries fixing this prefix may identify sibling choices.
        for permutation in &sym[self.seen..] {
            if path.iter().all(|&i| permutation[i] == i) {
                for (i, &j) in permutation.iter().enumerate() {
                    let a = root(&mut self.parent, i);
                    let b = root(&mut self.parent, j);
                    self.parent[a] = b;
                }
            }
        }
        self.seen = sym.len();
        while let Some(&v) = self.tied.get(self.cursor) {
            let earlier = &self.tied[..self.cursor];
            self.cursor += 1;
            let orbit = root(&mut self.parent, v);
            if earlier.iter().any(|&u| {
                root(&mut self.parent, u) == orbit
                    || (g.incoming[u] == g.incoming[v] && g.outgoing[u] == g.outgoing[v])
            }) {
                continue;
            }
            let mut child = self.cell.clone();
            for &u in &self.tied {
                if u != v {
                    child[u] += 1;
                }
            }
            return Some((v, child));
        }
        None
    }
}

fn partition(g: &Design) -> Vec<usize> {
    let mut labels: Vec<_> = g.labels.iter().collect();
    labels.sort_unstable();
    let mut cell: Vec<_> = g
        .labels
        .iter()
        .map(|label| labels.partition_point(|&l| l < label))
        .collect();
    refine(g, &mut cell);
    cell
}

pub(in super::super) fn refinement_mark(g: &Design) -> Vec<u8> {
    write(g, &partition(g), 0)
}

pub(super) fn run(g: &Design, limit: usize) -> Result<Leaf, StepLimit> {
    let mut cell = partition(g);
    let initial = cell.clone();
    let (mut first, mut best): (Option<Leaf>, Option<Leaf>) = (None, None);
    let mut sym = vec![];
    let mut path = vec![];
    let mut stack = vec![];
    // Explicit stack keeps the search budget independent of thread stack size.
    for _ in 0..limit {
        if let Some(frame) = Frame::new(&cell) {
            stack.push(frame);
        } else {
            let leaf = Leaf {
                bytes: write(g, &cell, 1),
                order: cell,
                path: path.clone(),
            };
            let equal = [first.as_ref(), best.as_ref()]
                .into_iter()
                .flatten()
                .find(|old| old.bytes == leaf.bytes);
            if let Some(old) = equal {
                sym.push(leaf.onto(old));
                // The common prefix ends at the choice whose subtree is mirrored.
                let common = old
                    .path
                    .iter()
                    .zip(&path)
                    .take_while(|(a, b)| a == b)
                    .count();
                stack.truncate(common + 1);
                path.truncate(common + 1);
            } else {
                if first.is_none() {
                    first = Some(leaf.clone());
                }
                if best.as_ref().is_none_or(|old| leaf.bytes < old.bytes) {
                    best = Some(leaf);
                }
            }
        }
        loop {
            let depth = stack.len();
            let Some(frame) = stack.last_mut() else {
                return Ok(best.expect("a finite partition has a leaf"));
            };
            path.truncate(depth - 1);
            if let Some((v, next)) = frame.child(g, &path, &sym) {
                path.push(v);
                cell = next;
                refine(g, &mut cell);
                break;
            }
            stack.pop();
        }
    }
    Err(StepLimit {
        possibly_equal: write(g, &initial, 0),
    })
}
