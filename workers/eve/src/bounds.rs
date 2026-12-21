//! Bound producers. Each method has separate schedule and coverage evidence.
//! Only the frozen evaluator may turn an identified bound into a receipt.
use super::Precision::{self, *};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundError {
    Inapplicable,
    Overflow,
    Vacuous,
    Budget,
}
use BoundError::*;

/// Attestations concern the executing target, independent of the producer.
/// Work includes replay. The chart reserves one cell per ordered pair.
pub struct Evidence {
    pub rne: bool,
    pub gradual: bool,
    pub covered: bool,
    pub separate: bool,
    pub independent: bool,
    pub zero_sign_observable: bool,
    pub work: usize,
    pub cells: usize,
}
impl Evidence {
    fn require(&self, work: usize, cells: usize) -> Result<(), BoundError> {
        if !self.rne || !self.gradual || !self.covered || self.zero_sign_observable {
            return Err(Inapplicable);
        }
        if self.work < work || self.cells < cells {
            return Err(Budget);
        }
        // Also check the local arithmetic used to form the enclosures.
        let (single, double) = arithmetic_words();
        check_arithmetic(single, double)
    }
}

type ArithmeticWords = ([u32; 6], [u64; 6]);

fn arithmetic_words() -> ArithmeticWords {
    use std::hint::black_box as opaque;
    #[cfg(test)]
    if let Some(words) = NEXT_WORDS.take() {
        return words;
    }
    let x = opaque(1. + f32::EPSILON);
    let y = opaque(1. - f32::EPSILON);
    let tie = opaque(f32::EPSILON / 2.);
    let single = [
        1. + tie,
        x + tie,
        opaque(f32::from_bits(1)) * 8388608.,
        opaque(f32::MIN_POSITIVE) * 0.5,
        x * y - 1.,
        opaque(x * y) - 1.,
    ];
    let x = opaque(1. + f64::EPSILON);
    let y = opaque(1. - f64::EPSILON);
    let tie = opaque(f64::EPSILON / 2.);
    let double = [
        1. + tie,
        x + tie,
        opaque(f64::from_bits(1)) * 4503599627370496.,
        opaque(f64::MIN_POSITIVE) * 0.5,
        x * y - 1.,
        opaque(x * y) - 1.,
    ];
    (single.map(f32::to_bits), double.map(f64::to_bits))
}

fn check_arithmetic(single: [u32; 6], double: [u64; 6]) -> Result<(), BoundError> {
    if single != [0x3f800000, 0x3f800002, 1 << 23, 1 << 22, 0, 0]
        || double
            != [
                0x3ff0000000000000,
                0x3ff0000000000002,
                1 << 52,
                1 << 51,
                0,
                0,
            ]
    {
        return Err(Inapplicable);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub struct Hull {
    pub lo: f32,
    pub hi: f32,
    pub radius: f64,
    pub valid: bool,
}

// The exact residual of a rounded subtraction tells us whether to move up.
fn distance(a: f32, r: f64) -> f64 {
    let (x, y) = (f64::from(a), -r);
    let d = x + y;
    let t = d - x;
    let residual = (x - (d - t)) + (y - t);
    if (d > 0. && residual > 0.) || (d < 0. && residual < 0.) {
        d.abs().next_up()
    } else {
        d.abs()
    }
}
fn hull(lo: f32, hi: f32, r: f64, valid: bool) -> Result<Hull, BoundError> {
    if !r.is_finite() {
        return Err(Inapplicable);
    }
    let radius = distance(lo, r).max(distance(hi, r));
    if !radius.is_finite() {
        return Err(Overflow);
    }
    Ok(Hull {
        lo,
        hi,
        radius,
        valid,
    })
}

#[derive(Clone, Copy)]
pub struct Leaf {
    pub lo: f32,
    pub hi: f32,
    pub weight: f32,
}
pub const ORDERED_TREE: &str = "OrderedTreeHull@1";

/// Inputs are converted binary32 words in the fixed, attested leaf order.
pub fn ordered_tree(leaves: &[Leaf], reference: f64, e: &Evidence) -> Result<Hull, BoundError> {
    let n = leaves.len();
    if !(1..=64).contains(&n) || !e.separate {
        return Err(Inapplicable);
    }
    e.require(2 * n * n * n, n * n)?;
    let mut chart = vec![(0f32, 0f32); n * n];
    for (i, &Leaf { lo, hi, weight }) in leaves.iter().enumerate() {
        if lo > hi || ![lo, hi, weight].iter().all(|x| x.is_finite()) {
            return Err(Inapplicable);
        }
        let (a, b) = (lo * weight, hi * weight);
        if !a.is_finite() || !b.is_finite() {
            return Err(Overflow);
        }
        chart[i * n + i] = (a.min(b), a.max(b));
    }
    for span in 1..n {
        for i in 0..n - span {
            let j = i + span;
            let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
            for k in i..j {
                let left = chart[i * n + k];
                let right = chart[(k + 1) * n + j];
                let (a, b) = (left.0 + right.0, left.1 + right.1);
                if !a.is_finite() || !b.is_finite() {
                    return Err(Overflow);
                }
                lo = lo.min(a);
                hi = hi.max(b);
            }
            chart[i * n + j] = (lo, hi);
        }
    }
    let (lo, hi) = chart[n - 1];
    hull(lo, hi, reference, true)
}

pub const AFFINE: &str = "AffineHull@1";
#[derive(Clone, Copy)]
pub enum Modes {
    Fused,
    Separate,
    Both,
}
#[derive(Clone, Copy)]
pub struct AffineStep {
    pub declared: f64,
    pub stored: f32,
    pub input: f32,
    pub modes: Modes,
    pub reference: f64,
    pub valid: bool,
}
/// Independent scalar choices with one binary64 to binary32 coefficient
/// conversion. Inputs and state have binary32 storage. No zero-sign claims.
pub fn affine_hull(
    initial: f32,
    steps: &[AffineStep],
    e: &Evidence,
) -> Result<Vec<Hull>, BoundError> {
    if !e.independent || !initial.is_finite() || !(1..=1 << 20).contains(&steps.len()) {
        return Err(Inapplicable);
    }
    e.require(2 * steps.len(), steps.len())?;
    let mut result = Vec::with_capacity(steps.len());
    let (mut lo, mut hi) = (initial, initial);
    for s in steps {
        let (a, b) = (s.stored, s.input);
        if !a.is_finite() || !b.is_finite() || (s.declared as f32).to_bits() != a.to_bits() {
            return Err(Inapplicable);
        }
        let old = [lo, hi];
        lo = f32::INFINITY;
        hi = f32::NEG_INFINITY;
        for x in old {
            let mut include = |v: f32| -> Result<(), BoundError> {
                if !v.is_finite() {
                    return Err(Overflow);
                }
                lo = lo.min(v);
                hi = hi.max(v);
                Ok(())
            };
            if matches!(s.modes, Modes::Separate | Modes::Both) {
                if !e.separate {
                    return Err(Inapplicable);
                }
                include(a * x + b)?
            }
            // Explicit alternative being bounded, never a reference operation.
            if matches!(s.modes, Modes::Fused | Modes::Both) {
                include(a.mul_add(x, b))?
            }
        }
        result.push(hull(lo, hi, s.reference, s.valid)?)
    }
    if !result.iter().any(|h| h.valid) {
        return Err(Vacuous);
    }
    Ok(result)
}

#[derive(Clone, Copy)]
pub struct Linear {
    pub lambda: f64,
    pub input: Precision,
    pub state: Precision,
}
impl Precision {
    fn max(self) -> f64 {
        match self {
            F32 => f32::MAX as f64,
            F16 => 65504.,
            Bf16 => f32::from_bits(0x7f7f0000) as f64,
        }
    }
    fn eta(self) -> f64 {
        let e = match self {
            F32 => -150,
            F16 => -25,
            Bf16 => -134,
        };
        f64::from_bits(((1023 + e) as u64) << 52)
    }
    fn coefficient(self, x: f64) -> Result<f64, BoundError> {
        let magnitude = x.abs();
        let binade = f64::from_bits(magnitude.to_bits() & (0x7ff << 52));
        let step = (binade * self.u()).max(self.eta()) * 2.;
        let stored = (magnitude / step).round_ties_even() * step;
        if !x.is_finite()
            || stored > self.max()
            || (stored - magnitude).abs() > self.u() * magnitude
        {
            return Err(Inapplicable);
        }
        Ok(stored)
    }
}
fn gamma(k: f64, u: f64) -> f64 {
    k * u / (1. - k * u)
}

/// Separate product and sum, zero initial state, one channel. The absolute
/// shadow and the sum of powers follow the declared coefficient.
pub fn linear_bound(
    model: Linear,
    x: &[f64],
    reference: &[f64],
    e: &Evidence,
) -> Result<Vec<f64>, BoundError> {
    let Linear {
        lambda,
        input,
        state,
    } = model;
    if !e.separate || x.len() != reference.len() || (state != F32 && input != state) {
        return Err(Inapplicable);
    }
    if x.is_empty() {
        return Err(Vacuous);
    }
    e.require(x.len().saturating_mul(2), x.len())?;
    let stored = state.coefficient(lambda)?;
    let us = state.u();
    let (ui, eta) = if input == F32 {
        (0., 0.)
    } else {
        (input.u(), input.eta())
    };
    let eta_mul = if stored == 1. { 0. } else { state.eta() };
    let k = |t: usize| {
        if lambda == 1. {
            (t - 1) as f64
        } else {
            3. * t as f64
        }
    };
    let max = k(x.len());
    if max * us >= 1. {
        return Err(Vacuous);
    }
    let ur = f64::EPSILON / 2.;
    let inflate = 1. + 2. * gamma(max + 4., ur);
    let (mut w, mut powers, mut h) = (0., 0., 0.);
    let mut radii = Vec::with_capacity(x.len());
    for (j, (&v, &r)) in x.iter().zip(reference).enumerate() {
        if !v.is_finite() || !r.is_finite() || (v as f32) as f64 != v {
            return Err(Inapplicable);
        }
        if v.abs() * (1. + ui) >= input.max() {
            return Err(Overflow);
        }
        h = lambda * h + v;
        if h != r {
            return Err(Inapplicable);
        }
        w = lambda.abs() * w + v.abs();
        powers = lambda.abs() * powers + 1.;
        let g = gamma(k(j + 1), us);
        let gr = gamma(k(j + 1), ur);
        // A full least subnormal bounds the unrepresentable half-ulp of f64.
        let absolute = (eta_mul + eta) * (1. + g) + f64::from_bits(1) * (1. + gr);
        let radius = ((g + ui * (1. + g) + gr) * w + absolute * powers) * inflate;
        if !radius.is_finite() || (w * (1. + g) + radius) * (1. + us) >= state.max() {
            return Err(Overflow);
        }
        radii.push(radius.next_up());
    }
    Ok(radii)
}

#[cfg(test)]
std::thread_local! {
    static NEXT_WORDS: std::cell::Cell<Option<ArithmeticWords>> = const { std::cell::Cell::new(None) };
}

#[test]
fn bad_arithmetic_words_refuse_bounds() {
    let evidence = Evidence {
        rne: true,
        gradual: true,
        covered: true,
        separate: true,
        independent: true,
        zero_sign_observable: false,
        work: 2,
        cells: 1,
    };
    let model = Linear {
        lambda: 1.,
        input: F32,
        state: F32,
    };
    let bound = || linear_bound(model, &[1.], &[1.], &evidence);
    assert!(bound().is_ok());
    let (single, double) = arithmetic_words();
    for i in 0..6 {
        let mut wrong = single;
        wrong[i] ^= 1;
        NEXT_WORDS.set(Some((wrong, double)));
        assert_eq!(bound(), Err(Inapplicable));
        let mut wrong = double;
        wrong[i] ^= 1;
        NEXT_WORDS.set(Some((single, wrong)));
        assert_eq!(bound(), Err(Inapplicable));
    }
    assert!(bound().is_ok());
}
