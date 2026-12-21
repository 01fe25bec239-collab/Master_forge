//! Differential experiments only. These are not calibrated model screens.
use mf_eve::{Attention, Scan, VERSION, attention_grid, probes, scan_grid};
use mf_reference::exp;
use std::collections::BTreeSet;

#[test]
fn cases_replay_and_include_edges() {
    let a = probes(11);
    assert_eq!(a.seed, 11);
    assert_eq!(a.version, VERSION);
    assert_eq!(a.cases, probes(11).cases);
    assert_ne!(a.cases, probes(12).cases);
    assert!(a.cases.iter().any(Vec::is_empty));
    assert!(a.cases.iter().any(|x| x.len() >= 1024));
    for word in [0, 1, 1 << 31, 0x80000001, 0x7f7fffff, 0xff7fffff] {
        assert!(a.cases.iter().flatten().any(|v| v.to_bits() == word))
    }
}

#[test]
fn distinct_attention_grid() {
    let mut expected = BTreeSet::new();
    for t in [1, 2, 15, 16, 17, 64] {
        for d in [1, 4, 32] {
            for chunk in [1, 4, 16] {
                for sigma in [1f32, 20.] {
                    expected.insert((t, d, chunk, sigma.to_bits()));
                }
            }
        }
    }
    for a in attention_grid(1) {
        assert!(expected.remove(&(a.t, a.d, a.chunk, a.sigma.to_bits())));
        for values in [&a.q, &a.k, &a.v] {
            assert_eq!(values.len(), a.t * a.d);
        }
    }
    assert!(expected.is_empty());
}

#[test]
fn distinct_scan_grid() {
    let mut expected = BTreeSet::new();
    for t in [1, 2, 31, 32, 33, 128] {
        for d in [1, 4] {
            for chunk in [1, 8, 32] {
                for (lo, hi) in [(0.5f32, 1f32), (1e-4, 1e-2)] {
                    expected.insert((t, d, chunk, lo.to_bits(), hi.to_bits()));
                }
            }
        }
    }
    for s in scan_grid(1) {
        let (lo, hi) = s.range;
        assert!(expected.remove(&(s.t, s.d, s.chunk, lo.to_bits(), hi.to_bits())));
        assert_eq!(s.a.len(), s.t * s.d);
        assert_eq!(s.b.len(), s.t * s.d);
        assert!(s.a.iter().all(|a| (lo..=hi).contains(a)));
    }
    assert!(expected.is_empty());
}

#[test]
fn scaled_draws_match_fixed_seed() {
    // Independent SplitMix64 and Box-Muller calculation for each scale.
    for a in attention_grid(1).filter(|a| (a.t, a.d, a.chunk) == (1, 1, 1)) {
        let expected = if a.sigma == 1. {
            [0xbce76c03, 0xbe6963bc, 0x3dd32159]
        } else {
            [0xc121fc3d, 0x410a492d, 0xc1a9d4af]
        };
        assert_eq!([a.q[0], a.k[0], a.v[0]].map(f32::to_bits), expected);
    }
    for s in scan_grid(1).filter(|s| (s.t, s.d, s.chunk) == (1, 1, 1)) {
        assert_eq!(
            s.b[0].to_bits(),
            if s.range.0 == 0.5 {
                0x3f40d4fc
            } else {
                0x3dd32159
            }
        );
    }
}

fn dot(q: &[f32], k: &[f32]) -> f64 {
    q.iter().zip(k).map(|(&a, &b)| a as f64 * b as f64).sum()
}

fn attention_oracle(a: &Attention) -> (Vec<f64>, Vec<f64>) {
    let (t, d) = (a.t, a.d);
    let mut y = vec![0.; t * d];
    let mut mag = y.clone();
    let scale = 1. / (d as f64).sqrt();
    for i in 0..t {
        let q = &a.q[i * d..(i + 1) * d];
        let mut scores: Vec<_> =
            a.k.chunks(d)
                .take(i + 1)
                .map(|k| dot(q, k) * scale)
                .collect();
        let max = scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        for s in &mut scores {
            *s = exp(*s - max)
        }
        let sum = scores.iter().sum::<f64>();
        for j in 0..d {
            let r = i * d + j;
            for (s, &p) in scores.iter().enumerate() {
                y[r] += p / sum * a.v[s * d + j] as f64
            }
            for (s, &p) in scores.iter().enumerate() {
                let sigma = q
                    .iter()
                    .zip(&a.k[s * d..])
                    .map(|(&x, &z)| (x as f64 * z as f64).abs())
                    .sum::<f64>()
                    * scale;
                mag[r] += p / sum * (1. + sigma) * ((a.v[s * d + j] as f64).abs() + y[r].abs());
            }
        }
    }
    (y, mag)
}

// Tiled online attention. Variant zero keeps all normalizations and masks.
fn attention(a: &Attention, fault: usize) -> Vec<f32> {
    let (d, c) = (a.d, a.chunk);
    let scale = if fault == 7 {
        1.
    } else {
        1. / (d as f32).sqrt()
    };
    let mut y = vec![];
    for i in 0..a.t {
        let mut max = f32::NEG_INFINITY;
        let mut norm = 0.;
        let mut acc = vec![0f32; d];
        for start in (0..=i).step_by(c) {
            let mut end = (start + c).min(a.t);
            if fault == 5 && end > start + 1 {
                end -= 1
            }
            let scores: Vec<_> = (start..end)
                .map(|k| {
                    if fault != 6 && k > i + usize::from(fault == 1) {
                        return f32::NEG_INFINITY;
                    }
                    (0..d).map(|j| a.q[i * d + j] * a.k[k * d + j]).sum::<f32>() * scale
                })
                .collect();
            let next = if fault == 4 {
                0.
            } else {
                scores.iter().copied().fold(max, f32::max)
            };
            let adjust = (max - next).exp();
            if !matches!(fault, 3 | 4) {
                norm *= adjust
            }
            if !matches!(fault, 2..=4) {
                for x in &mut acc {
                    *x *= adjust
                }
            }
            for (k, score) in scores.into_iter().enumerate() {
                let p = (score - next).exp();
                norm += p;
                for (j, x) in acc.iter_mut().enumerate() {
                    *x += p * a.v[(start + k) * d + j]
                }
            }
            if fault == 8 {
                for x in &mut acc {
                    let bits = x.to_bits();
                    *x = f32::from_bits((bits + 0x7fff + ((bits >> 16) & 1)) & 0xffff0000)
                }
            }
            max = next;
        }
        y.extend(acc.into_iter().map(|x| x / norm));
    }
    y
}

fn scan_oracle(s: &Scan) -> (Vec<f64>, Vec<f64>) {
    let mut y = vec![0.; s.t * s.d];
    let mut mag = y.clone();
    for j in 0..s.d {
        let mut h = 0.;
        for t in 0..s.t {
            let r = t * s.d + j;
            h = s.a[r] as f64 * h + s.b[r] as f64;
            y[r] = h;
            let mut log = 0f64;
            for k in (0..=t).rev() {
                let idx = k * s.d + j;
                mag[r] += log.exp() * (1. + log.abs() + (t - k) as f64) * (s.b[idx] as f64).abs();
                log += (s.a[idx] as f64).ln();
            }
        }
    }
    (y, mag)
}

fn scan(s: &Scan, fault: usize) -> Vec<f32> {
    let mut y = vec![0.; s.t * s.d];
    for j in 0..s.d {
        let ix = |t: usize| t * s.d + j;
        let mut carry = 0.;
        for first in (0..s.t).step_by(s.chunk) {
            let end = (first + s.chunk).min(s.t);
            let mut prod = 1.;
            let mut sum = 0.;
            for t in first..end {
                if fault == 4 {
                    prod *= s.a[ix(t)];
                    sum += s.b[ix(t)] / prod;
                    y[ix(t)] = prod * (carry + sum);
                    continue;
                }
                let log = |k| (s.a[ix(k)] + if fault == 6 { 1e-6 } else { 0. }).ln();
                let decay = |l: usize, r: usize| (l..r).map(log).sum::<f32>().exp();
                let mut h = 0.;
                for k in first..=t {
                    h += decay(k + usize::from(fault != 1), t + 1) * s.b[ix(k)]
                }
                if fault == 5 {
                    for k in t + 1..end {
                        h += s.b[ix(k)]
                    }
                }
                if fault != 2 {
                    h += carry * decay(first, t + usize::from(fault != 3))
                }
                y[ix(t)] = h;
            }
            carry = y[ix(end - 1)];
        }
    }
    y
}

fn differs((y, m): &(Vec<f64>, Vec<f64>), candidate: Vec<f32>, n: usize, c: f64) -> bool {
    assert_eq!(candidate.len(), y.len());
    assert!(y.iter().chain(m).all(|v| v.is_finite()));
    let scale = (n as f64).sqrt() / 16777216.;
    (0..y.len()).any(|i| {
        !candidate[i].is_finite()
            || (candidate[i] as f64 - y[i]).abs() / (scale * m[i] + 1e-300) > c
    })
}

#[test]
fn planted_faults() {
    for seed in 1..=7 {
        let mut killed = [false; 9];
        for a in attention_grid(seed) {
            let expected = attention_oracle(&a);
            for (fault, found) in killed.iter_mut().enumerate() {
                if !*found && (fault != 4 || a.sigma == 20.) {
                    *found = differs(
                        &expected,
                        attention(&a, fault),
                        a.t + a.d,
                        1.9360557874729272,
                    )
                }
            }
            assert!(!killed[0], "attention control {seed}");
            if killed[1..].iter().all(|b| *b) {
                break;
            }
        }
        assert!(killed[4], "A4 seed {seed}");
        assert!(
            killed[1..].iter().all(|b| *b),
            "attention {seed} {killed:?}"
        );
        let mut killed = [false; 7];
        for s in scan_grid(seed) {
            let expected = scan_oracle(&s);
            for (fault, found) in killed.iter_mut().enumerate() {
                if !*found && (fault != 4 || s.range == (1e-4, 1e-2)) {
                    *found = differs(&expected, scan(&s, fault), s.t, 2.644004663747374)
                }
            }
            assert!(!killed[0], "scan control {seed}");
            if killed[1..].iter().all(|b| *b) {
                break;
            }
        }
        assert!(killed[4], "S4 seed {seed}");
        assert!(killed[1..].iter().all(|b| *b), "scan {seed} {killed:?}");
    }
}

#[test]
fn future_inputs_and_recorded_capture() {
    let base = [vec![1., 2., 3.], vec![2., 1., 4.]];
    let prefix = |x: &[Vec<f64>]| vec![x[0][0], x[1][0]];
    assert!(mf_eve::causality(&base, 1, prefix).unwrap().is_empty());
    let leak = mf_eve::causality(&base, 1, |x| vec![x[1][1] * 0.]).unwrap();
    assert!(leak.iter().all(|l| l.operand == 1));
    assert!(leak.iter().any(|l| l.replacement.is_nan()));
    // JOIN A ready fact only identifies the stored capture. The service
    // still has to check the full comparison group.
    let codec = mf_wire::Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, mf_wire::ALL).unwrap();
    let mut bytes = &include_bytes!("../../../schemas/recorded/capture-ready.bin")[..];
    let mf_wire::Message::Fact(f) = codec.receive(&mut bytes).unwrap().unwrap().body else {
        panic!()
    };
    assert_eq!(f.kind(), mf_wire::record::FactKind::CaptureReady);
    assert_eq!((f.attempt(), f.epoch()), (41, 3));
}
