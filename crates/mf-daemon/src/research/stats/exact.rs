//! Nonnegative integers in base 2^32. Only the operations needed for exact
//! binomial sums and cross-multiplication of rational probabilities.
use std::cmp::Ordering;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Nat(Vec<u32>);

impl Nat {
    fn new(x: u64) -> Self {
        let mut n = Self(vec![x as u32, (x >> 32) as u32]);
        n.trim();
        n
    }
    fn trim(&mut self) {
        while self.0.last() == Some(&0) {
            self.0.pop();
        }
    }
    fn cmp(&self, other: &Self) -> Ordering {
        self.0
            .len()
            .cmp(&other.0.len())
            .then_with(|| self.0.iter().rev().cmp(other.0.iter().rev()))
    }

    // Add (other * factor) shifted by whole limbs. The carry and one
    // accumulated limb together fit beside the product in 64 bits.
    fn add_scaled(&mut self, other: &Self, factor: u32, offset: usize) {
        let end = offset + other.0.len();
        self.0.resize(self.0.len().max(end + 1), 0);
        let mut carry = 0;
        for (i, &word) in other.0.iter().enumerate() {
            let slot = &mut self.0[offset + i];
            let value = word as u64 * factor as u64 + carry + *slot as u64;
            *slot = value as u32;
            carry = value >> 32;
        }
        // Each new shifted row extends one limb beyond preceding rows.
        self.0[end] = carry as u32;
        self.trim();
    }

    fn product(&self, other: &Self) -> Self {
        let mut out = Self::new(0);
        for (i, &word) in other.0.iter().enumerate() {
            out.add_scaled(self, word, i);
        }
        out
    }

    fn add(&mut self, other: &Self) {
        let mut carry = 0u64;
        self.0.resize(self.0.len().max(other.0.len()), 0);
        for (i, x) in self.0.iter_mut().enumerate() {
            let sum = *x as u64 + other.0.get(i).copied().unwrap_or(0) as u64 + carry;
            *x = sum as u32;
            carry = sum >> 32;
        }
        if carry != 0 {
            self.0.push(carry as u32);
        }
    }

    fn scale(&mut self, x: u64) {
        let mut carry = 0u128;
        for digit in &mut self.0 {
            let t = *digit as u128 * x as u128 + carry;
            *digit = t as u32;
            carry = t >> 32;
        }
        while carry != 0 {
            self.0.push(carry as u32);
            carry >>= 32;
        }
        self.trim();
    }

    fn div_rem(&mut self, d: u64) -> u64 {
        let mut rem = 0u128;
        for digit in self.0.iter_mut().rev() {
            let x = (rem << 32) + *digit as u128;
            *digit = (x / d as u128) as u32;
            rem = x % d as u128;
        }
        self.trim();
        rem as u64
    }

    fn decimal(&self) -> String {
        if self.0.is_empty() {
            return "0".into();
        }
        let mut number = self.clone();
        let mut digits = vec![];
        while !number.0.is_empty() {
            digits.push((b'0' + number.div_rem(10) as u8) as char);
        }
        digits.into_iter().rev().collect()
    }
}

#[derive(Clone, Debug)]
pub struct Probability {
    num: Nat,
    den: Nat,
}

impl Probability {
    // Convert a nonnegative binary64 bound in [0,1] without a decimal round trip.
    pub(super) fn dyadic(x: f64) -> Self {
        let bits = x.to_bits();
        let exponent = bits >> 52;
        let hidden = if exponent == 0 { 0 } else { 1u64 << 52 };
        let num = Nat::new((bits & ((1u64 << 52) - 1)) | hidden);
        let shift = 1075 - exponent.max(1) as usize;
        let mut den = vec![0; 1 + shift / 32];
        den[shift / 32] = 1 << (shift % 32);
        Self { num, den: Nat(den) }
    }

    pub fn new(num: u64, den: u64) -> Result<Self, &'static str> {
        if den == 0 || num > den {
            return Err(
                "Invalid probability. Use a numerator from zero to the positive denominator.",
            );
        }
        Ok(Self {
            num: Nat::new(num),
            den: Nat::new(den),
        })
    }
    /// Exact numerator and denominator as decimal integers, without reduction.
    pub fn fraction(&self) -> (String, String) {
        (self.num.decimal(), self.den.decimal())
    }
}
impl Ord for Probability {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.den == other.den {
            return self.num.cmp(&other.num);
        }
        self.num
            .product(&other.den)
            .cmp(&other.num.product(&self.den))
    }
}
impl PartialOrd for Probability {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Probability {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Probability {}

#[derive(Debug, Clone, Copy)]
pub enum Tail {
    Lower,
    Upper,
}

/// Inclusive tail at k successes in n independent trials under probability p/q.
/// Reflecting successes into failures makes both directions a lower tail.
pub fn binomial(n: u32, k: u32, p: u64, q: u64, tail: Tail) -> Result<Probability, &'static str> {
    if n == 0 || k > n || q == 0 || p > q {
        return Err(
            "Invalid binomial inputs. Supply positive trials, a feasible count and a probability.",
        );
    }
    let (k, p) = match tail {
        Tail::Lower => (k, p),
        Tail::Upper => (n - k, q - p),
    };
    if p == 0 || k == n {
        return Probability::new(1, 1);
    }
    if p == q {
        return Probability::new(0, 1);
    }
    let mut den = Nat::new(1);
    let mut term = Nat::new(1);
    for _ in 0..n {
        den.scale(q);
        term.scale(q - p);
    }
    let mut num = term.clone();
    for i in 0..k {
        // term_i = C(n,i) p^i (q-p)^(n-i). Both divisions are exact.
        assert_eq!(term.div_rem(q - p), 0);
        term.scale((n - i) as u64);
        assert_eq!(term.div_rem((i + 1) as u64), 0);
        term.scale(p);
        num.add(&term);
    }
    Ok(Probability { num, den })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolmRow {
    pub id: u64,
    /// Absence is untestable and occupies a slot with bookkeeping value one.
    pub raw: Option<Probability>,
    pub adjusted: Probability,
    pub rejected: bool,
}

/// Registered numeric IDs break ties. The full family remains in the result.
pub fn holm(
    family: &[u64],
    observed: &[(u64, Probability)],
    alpha: Probability,
) -> Result<Vec<HolmRow>, &'static str> {
    let one = Probability::new(1, 1)?;
    let mut maximum = Probability::new(0, 1)?;
    if family.is_empty() || alpha == maximum || alpha == one {
        return Err("Use a nonempty family and a level strictly between zero and one.");
    }
    let mut slots: BTreeMap<_, _> = family.iter().map(|&id| (id, None)).collect();
    if slots.len() != family.len() {
        return Err("Repeated family ID. Register each hypothesis once.");
    }
    for (id, p) in observed {
        let slot = slots
            .get_mut(id)
            .ok_or("Unregistered result. Supply a planned ID.")?;
        if slot.replace(p.clone()).is_some() {
            return Err("Repeated result. Supply one result per ID.");
        }
    }
    let mut sorted: Vec<_> = slots.into_iter().collect();
    sorted.sort_by(|a, b| {
        a.1.as_ref()
            .unwrap_or(&one)
            .cmp(b.1.as_ref().unwrap_or(&one))
            .then(a.0.cmp(&b.0))
    });
    let mut rows = Vec::new();
    for (i, (id, raw)) in sorted.into_iter().enumerate() {
        let mut scaled = raw.clone().unwrap_or_else(|| one.clone());
        scaled.num.scale((family.len() - i) as u64);
        maximum = maximum.max(scaled.min(one.clone()));
        rows.push(HolmRow {
            id,
            rejected: raw.is_some() && maximum <= alpha,
            raw,
            adjusted: maximum.clone(),
        });
    }
    Ok(rows)
}

#[test]
fn certified_factor_brackets() {
    fn powered(x: f64) -> Nat {
        // All 24 constants are positive normal binary64 values below 1.
        let bits = x.to_bits();
        let mantissa = (bits & ((1u64 << 52) - 1)) | (1u64 << 52);
        let mut raised = Nat::new(1);
        for _ in 0..23 {
            raised.scale(mantissa);
            raised.scale(1000);
        }
        raised
    }
    for (j, &x) in super::sequential::FACTORS.iter().enumerate() {
        let mut target = Nat::new(1);
        for _ in 0..j {
            target.scale(980);
        }
        let shift = 1075 - (x.to_bits() >> 52);
        assert_eq!(shift, 1075 - (x.next_up().to_bits() >> 52));
        for _ in 0..23 {
            target.scale(1u64 << shift);
        }
        assert!(powered(x).cmp(&target).is_le() && powered(x.next_up()).cmp(&target).is_gt());
    }
}

/// Every finite binary64 is an integer multiple of 2^-1074. Accumulate both
/// signs separately in these units, including integer weights, before taking
/// the difference. No floating-point product or partial sum is rounded.
pub(super) struct Sum {
    positive: Nat,
    negative: Nat,
}

impl Sum {
    pub(super) fn new() -> Self {
        Self {
            positive: Nat::new(0),
            negative: Nat::new(0),
        }
    }

    pub(super) fn add(&mut self, x: f64, weight: u64) {
        debug_assert!(x.is_finite());
        let bits = x.abs().to_bits();
        let exp = bits >> 52;
        let mut significand = bits & ((1 << 52) - 1);
        if exp != 0 {
            significand |= 1 << 52;
        }
        if significand == 0 {
            return;
        }
        let shift = exp.saturating_sub(1) as usize;
        let mut term = Nat::new(significand);
        term.scale(weight);
        term.scale(1 << (shift % 32));
        term.0.splice(..0, std::iter::repeat_n(0, shift / 32));
        if x < 0. {
            self.negative.add(&term);
        } else {
            self.positive.add(&term);
        }
    }

    /// Divide the exact signed sum by a positive count. Round once to nearest
    /// with ties to even, using the integer remainder and every discarded bit.
    pub(super) fn mean(self, count: u64) -> Result<f64, &'static str> {
        let negative = self.positive.cmp(&self.negative).is_lt();
        let (mut magnitude, small) = if negative {
            (self.negative, self.positive)
        } else {
            (self.positive, self.negative)
        };
        let mut borrow = 0i64;
        for (i, word) in magnitude.0.iter_mut().enumerate() {
            let value = *word as i64 - small.0.get(i).copied().unwrap_or(0) as i64 - borrow;
            *word = value as u32;
            borrow = i64::from(value < 0);
        }
        let remainder = magnitude.div_rem(count);
        let words = magnitude.0;
        let length = words.len() * 32 - words.last().map_or(0, |x| x.leading_zeros() as usize);
        let shift = length.saturating_sub(53);
        if shift > 2045 {
            return Err("Mean exceeds binary64 range. Rescale the measurements.");
        }
        let bit = |i: usize| (words[i / 32] >> (i % 32)) & 1;
        let mut mantissa = (shift..length)
            .rev()
            .fold(0u64, |m, i| (m << 1) | bit(i) as u64);
        let half = if shift == 0 {
            (2 * u128::from(remainder)).cmp(&u128::from(count))
        } else if bit(shift - 1) == 0 {
            Ordering::Less
        } else if remainder != 0 || (0..shift - 1).any(|i| bit(i) != 0) {
            Ordering::Greater
        } else {
            Ordering::Equal
        };
        if half.is_gt() || (half.is_eq() && mantissa & 1 != 0) {
            mantissa += 1;
        }
        // The leading normal bit contributes one to the biased exponent.
        // Addition also carries a rounded-up significand into the next binade.
        let bits = ((shift as u64) << 52) + mantissa;
        super::finite(f64::from_bits(bits | ((negative as u64) << 63)))
    }
}
