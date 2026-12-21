//! Reproducible test inputs only. No AIR sampler or sampling evidence.
pub const VERSION: u32 = 1;
pub struct Portfolio {
    pub version: u32,
    pub seed: u64,
    pub cases: Vec<Vec<f32>>,
}

// SplitMix64 and Box-Muller, local to this generator version.
struct Source(u64);
impl Source {
    fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut v = self.0;
        v = (v ^ (v >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        v = (v ^ (v >> 27)).wrapping_mul(0x94d049bb133111eb);
        let word = ((v ^ (v >> 31)) >> 32) as u32;
        (word as f64 + 0.5) / 4294967296.
    }
    fn normal(&mut self) -> f32 {
        ((-2. * self.unit().ln()).sqrt() * (std::f64::consts::TAU * self.unit()).cos()) as f32
    }
}

pub fn probes(seed: u64) -> Portfolio {
    let mut rng = Source(seed);
    let tiny = f32::from_bits(1);
    let mut cases = vec![
        vec![],
        vec![0.],
        vec![1., -1.],
        vec![-f32::MAX, -1., -tiny, -0., 0., tiny, 1., f32::MAX],
    ];
    for n in [1, 2, 16, 1024, 65536] {
        cases.push((0..n).map(|_| rng.normal()).collect());
    }
    Portfolio {
        version: VERSION,
        seed,
        cases,
    }
}

pub struct Attention {
    pub seed: u64,
    pub version: u32,
    pub t: usize,
    pub d: usize,
    pub chunk: usize,
    pub sigma: f32,
    pub q: Vec<f32>,
    pub k: Vec<f32>,
    pub v: Vec<f32>,
}
pub struct Scan {
    pub seed: u64,
    pub version: u32,
    pub t: usize,
    pub d: usize,
    pub chunk: usize,
    pub range: (f32, f32),
    pub a: Vec<f32>,
    pub b: Vec<f32>,
}
fn grid(lengths: &[usize], widths: &[usize], chunks: &[usize]) -> Vec<(usize, usize, usize, bool)> {
    let mut cases = vec![];
    for &t in lengths {
        for &d in widths {
            for &chunk in chunks {
                for extreme in [false, true] {
                    cases.push((t, d, chunk, extreme))
                }
            }
        }
    }
    cases
}
pub fn attention_grid(seed: u64) -> impl Iterator<Item = Attention> {
    let mut rng = Source(seed);
    grid(&[1, 2, 15, 16, 17, 64], &[1, 4, 32], &[1, 4, 16])
        .into_iter()
        .map(move |(t, d, chunk, extreme)| {
            let sigma = if extreme { 20. } else { 1. };
            let mut draw = || (0..t * d).map(|_| rng.normal() * sigma).collect();
            Attention {
                seed,
                version: VERSION,
                t,
                d,
                chunk,
                sigma,
                q: draw(),
                k: draw(),
                v: draw(),
            }
        })
}
pub fn scan_grid(seed: u64) -> impl Iterator<Item = Scan> {
    let mut rng = Source(seed);
    grid(&[1, 2, 31, 32, 33, 128], &[1, 4], &[1, 8, 32])
        .into_iter()
        .map(move |(t, d, chunk, extreme)| {
            let (lo, hi) = if extreme { (1e-4, 1e-2) } else { (0.5, 1.) };
            Scan {
                seed,
                version: VERSION,
                t,
                d,
                chunk,
                range: (lo, hi),
                a: (0..t * d)
                    .map(|_| lo + (hi - lo) * rng.unit() as f32)
                    .collect(),
                b: (0..t * d).map(|_| rng.normal()).collect(),
            }
        })
}

pub struct Leak {
    pub operand: usize,
    pub replacement: f64,
}
/// The callback returns the observed prefix, including any carry ports.
pub fn causality(
    inputs: &[Vec<f64>],
    cut: usize,
    prefix: impl Fn(&[Vec<f64>]) -> Vec<f64>,
) -> Option<Vec<Leak>> {
    if inputs.is_empty() || cut == 0 || inputs.iter().any(|v| cut >= v.len()) {
        return None;
    }
    let baseline = prefix(inputs);
    if baseline.is_empty() || baseline.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let mut trial = inputs.to_vec();
    let mut leaks = vec![];
    for operand in 0..inputs.len() {
        for replacement in [0., 1., 1e30, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            trial[operand][cut..].fill(replacement);
            let actual = prefix(&trial);
            if !actual
                .iter()
                .map(|x| x.to_bits())
                .eq(baseline.iter().map(|x| x.to_bits()))
            {
                leaks.push(Leak {
                    operand,
                    replacement,
                });
            }
        }
        trial[operand].clone_from(&inputs[operand])
    }
    Some(leaks)
}
