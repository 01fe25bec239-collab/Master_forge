//! Standalone exhaustive reference for the small random graph bank.
//! Compile this file directly with rustc -O to check the reference count.
//! It shares no graph, labelling or comparison implementation with the subject.

struct Generator(u64);

impl Generator {
    fn draw(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) % bound as u64) as usize
    }
}

pub struct Case {
    pub colors: Vec<u32>,
    pub edges: Vec<(usize, usize)>,
}

pub fn cases() -> Vec<Case> {
    let mut rng = Generator(20261219);
    (0..60_000)
        .map(|_| {
            let n = rng.draw(6) + 1;
            let density = rng.draw(9) + 1;
            let palette = rng.draw(3) + 1;
            let colors = (0..n).map(|_| rng.draw(palette) as u32).collect();
            let mut edges = Vec::new();
            for i in 0..n {
                for j in 0..n {
                    if rng.draw(10) < density {
                        edges.push((i, j));
                    }
                }
            }
            Case { colors, edges }
        })
        .collect()
}

// For a simple directed graph (loops allowed), six nodes need at most
// 36 adjacency bits and 12 colour bits. Keep the size above those bits.
fn visit(colors: &[u32], adjacency: &[[u64; 6]; 6], order: &mut [usize], pos: usize) -> u64 {
    if pos == order.len() {
        let mut key = (order.len() as u64) << 48;
        for (i, &v) in order.iter().enumerate() {
            key |= (colors[v] as u64) << (36 + 2 * i);
            for (j, &w) in order.iter().enumerate() {
                key |= adjacency[v][w] << (6 * i + j);
            }
        }
        return key;
    }
    let mut best = u64::MAX;
    for next in pos..order.len() {
        order.swap(pos, next);
        best = best.min(visit(colors, adjacency, order, pos + 1));
        order.swap(pos, next);
    }
    best
}

pub fn minimum(case: &Case) -> u64 {
    let n = case.colors.len();
    assert!(n <= 6 && case.colors.iter().all(|&c| c < 4));
    let mut adjacency = [[0; 6]; 6];
    for &(i, j) in &case.edges {
        assert!(i < n && j < n && adjacency[i][j] == 0);
        adjacency[i][j] = 1;
    }
    let mut order = [0, 1, 2, 3, 4, 5];
    visit(&case.colors, &adjacency, &mut order[..n], 0)
}

#[cfg(not(test))]
fn main() {
    let keys: std::collections::BTreeSet<_> = cases().iter().map(minimum).collect();
    assert_eq!(keys.len(), 26_412);
}
