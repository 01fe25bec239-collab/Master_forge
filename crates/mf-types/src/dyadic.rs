//! The exact dyadic number `m · 2^e`. Every finite binary floating point value is one.
//!
//! The form is unique: `m` is odd, or `m = 0` and `e = 0`. Equal values have equal
//! fields, so derived equality, ordering by [`Ord`] and hashing are exact.
//! A dyadic number is a value: the sign of a floating point zero and NaN payloads are
//! float bits and are not kept here.

use std::cmp::Ordering;
use std::fmt;

/// Why a dyadic number could not be made or computed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DyadicError {
    /// The float was NaN or infinite.
    NotFinite,
    /// The exact result does not fit into the 128-bit mantissa or 32-bit exponent.
    Overflow,
}

impl fmt::Display for DyadicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFinite => {
                f.write_str("NaN and infinity are not exact numbers and were refused")
            }
            Self::Overflow => f.write_str(
                "the exact result is too large for a dyadic number; nothing was rounded",
            ),
        }
    }
}

impl std::error::Error for DyadicError {}

/// An exact number `mantissa · 2^exponent`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Dyadic {
    m: i128,
    e: i32,
}

impl Dyadic {
    /// Zero.
    pub const ZERO: Self = Self { m: 0, e: 0 };

    /// `m · 2^e`, brought into the unique form.
    pub fn from_parts(m: i128, e: i32) -> Result<Self, DyadicError> {
        if m == 0 {
            return Ok(Self::ZERO);
        }
        let tz = m.trailing_zeros();
        let e = e.checked_add(tz as i32).ok_or(DyadicError::Overflow)?;
        Ok(Self { m: m >> tz, e })
    }

    /// An integer.
    pub fn from_int(n: i64) -> Self {
        Self::from_parts(n as i128, 0).expect("an i64 always fits")
    }

    /// The exact value of a finite `f64`. Both zeros give [`Dyadic::ZERO`].
    pub fn from_f64(x: f64) -> Result<Self, DyadicError> {
        let bits = x.to_bits();
        let neg = bits >> 63 == 1;
        let exp = ((bits >> 52) & 0x7ff) as i32;
        let frac = (bits & ((1u64 << 52) - 1)) as i128;
        if exp == 0x7ff {
            return Err(DyadicError::NotFinite);
        }
        let (m, e) = if exp == 0 {
            (frac, -1074)
        } else {
            (frac | (1i128 << 52), exp - 1075)
        };
        Self::from_parts(if neg { -m } else { m }, e)
    }

    /// The `f64` with exactly this value, or `None` if no `f64` has it.
    pub fn to_f64_exact(self) -> Option<f64> {
        if self.m == 0 {
            return Some(0.0);
        }
        if 128 - self.m.unsigned_abs().leading_zeros() > 53 {
            return None;
        }
        let mut x = self.m as f64; // exact: at most 53 significant bits
        let mut e = self.e;
        while e != 0 {
            let step = e.clamp(-1000, 1000);
            x *= f64::from_bits(((step + 1023) as u64) << 52);
            e -= step;
        }
        (Self::from_f64(x) == Ok(self)).then_some(x)
    }

    /// The mantissa of the unique form.
    pub const fn mantissa(self) -> i128 {
        self.m
    }

    /// The exponent of the unique form.
    pub const fn exponent(self) -> i32 {
        self.e
    }

    /// True if below zero.
    pub const fn is_negative(self) -> bool {
        self.m < 0
    }

    /// True if zero.
    pub const fn is_zero(self) -> bool {
        self.m == 0
    }

    /// `-self`.
    pub fn checked_neg(self) -> Result<Self, DyadicError> {
        let m = self.m.checked_neg().ok_or(DyadicError::Overflow)?;
        Ok(Self { m, e: self.e })
    }

    /// Exact sum.
    pub fn checked_add(self, other: Self) -> Result<Self, DyadicError> {
        if self.m == 0 {
            return Ok(other);
        }
        if other.m == 0 {
            return Ok(self);
        }
        let (lo, hi) = if self.e <= other.e {
            (self, other)
        } else {
            (other, self)
        };
        let shift = (hi.e as i64 - lo.e as i64) as u32;
        let hm = shl_exact(hi.m, shift)?;
        let m = hm.checked_add(lo.m).ok_or(DyadicError::Overflow)?;
        Self::from_parts(m, lo.e)
    }

    /// Exact difference.
    pub fn checked_sub(self, other: Self) -> Result<Self, DyadicError> {
        self.checked_add(other.checked_neg()?)
    }

    /// Exact product.
    pub fn checked_mul(self, other: Self) -> Result<Self, DyadicError> {
        let m = self.m.checked_mul(other.m).ok_or(DyadicError::Overflow)?;
        let e = self.e.checked_add(other.e).ok_or(DyadicError::Overflow)?;
        Self::from_parts(m, e)
    }
}

fn shl_exact(m: i128, shift: u32) -> Result<i128, DyadicError> {
    if shift >= 127 {
        return Err(DyadicError::Overflow);
    }
    let r = m << shift;
    if r >> shift == m {
        Ok(r)
    } else {
        Err(DyadicError::Overflow)
    }
}

impl Ord for Dyadic {
    fn cmp(&self, other: &Self) -> Ordering {
        let (a, b) = (*self, *other);
        match (a.m.signum(), b.m.signum()) {
            (x, y) if x != y => return x.cmp(&y),
            (0, 0) => return Ordering::Equal,
            _ => {}
        }
        // Same nonzero sign: compare magnitudes, then flip for negative values.
        let mag = |d: Dyadic| {
            let u = d.m.unsigned_abs();
            (u, (128 - u.leading_zeros()) as i64 + d.e as i64)
        };
        let ((ua, ta), (ub, tb)) = (mag(a), mag(b));
        let ord = if ta != tb {
            ta.cmp(&tb)
        } else {
            // Same top bit position: shifting the larger exponent stays below 2^128.
            let (sa, sb) = if a.e >= b.e {
                (ua << (a.e - b.e) as u32, ub)
            } else {
                (ua, ub << (b.e - a.e) as u32)
            };
            sa.cmp(&sb)
        };
        if a.m < 0 { ord.reverse() } else { ord }
    }
}

impl PartialOrd for Dyadic {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Dyadic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.e == 0 {
            write!(f, "{}", self.m)
        } else {
            write!(f, "{}*2^{}", self.m, self.e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(m: i128, e: i32) -> Dyadic {
        Dyadic::from_parts(m, e).unwrap()
    }

    #[test]
    fn unique_form() {
        assert_eq!(d(4, 0), d(1, 2));
        assert_eq!(d(0, 9), Dyadic::ZERO);
        assert_eq!(d(6, -1).mantissa(), 3);
        assert_eq!(d(6, -1).exponent(), 0);
    }

    #[test]
    fn floats_round_trip_exactly() {
        let cases = [
            0.0,
            1.0,
            -1.5,
            0.1,
            f64::MAX,
            f64::MIN_POSITIVE,
            f64::from_bits(1),
            -f64::from_bits(1),
            f64::EPSILON,
            1e300,
            -2.5e-310,
        ];
        for x in cases {
            let v = Dyadic::from_f64(x).unwrap();
            assert_eq!(v.to_f64_exact().unwrap().to_bits(), x.to_bits(), "{x}");
        }
        assert_eq!(Dyadic::from_f64(-0.0).unwrap(), Dyadic::ZERO);
        assert_eq!(Dyadic::from_f64(f64::NAN), Err(DyadicError::NotFinite));
        assert_eq!(Dyadic::from_f64(f64::INFINITY), Err(DyadicError::NotFinite));
        assert_eq!(d(1, 1024).to_f64_exact(), None);
        assert_eq!(d(1, -1075).to_f64_exact(), None);
        assert_eq!(d((1 << 53) + 1, 0).to_f64_exact(), None);
    }

    #[test]
    fn arithmetic_is_exact_or_refused() {
        let a = Dyadic::from_f64(0.1).unwrap();
        let b = Dyadic::from_f64(0.2).unwrap();
        let s = a.checked_add(b).unwrap();
        assert_ne!(s, Dyadic::from_f64(0.3).unwrap());
        assert_eq!(s.checked_sub(b).unwrap(), a);
        assert_eq!(d(3, -2).checked_mul(d(5, 1)).unwrap(), d(15, -1));
        assert_eq!(d(1, 200).checked_add(d(1, 0)), Err(DyadicError::Overflow));
        assert_eq!(
            d(i128::MAX, 0).checked_add(d(1, 0)),
            Err(DyadicError::Overflow)
        );
        assert_eq!(
            d(1, i32::MAX).checked_mul(d(1, 1)),
            Err(DyadicError::Overflow)
        );
    }

    #[test]
    fn order_matches_floats() {
        let xs = [
            -1e10, -3.0, -0.5, -1e-300, 0.0, 1e-310, 0.25, 1.0, 1.5, 7.0, 1e300,
        ];
        for x in xs {
            for y in xs {
                let (a, b) = (Dyadic::from_f64(x).unwrap(), Dyadic::from_f64(y).unwrap());
                assert_eq!(a.cmp(&b), x.partial_cmp(&y).unwrap(), "{x} vs {y}");
            }
        }
        assert!(d(3, 0) > d(5, -1));
        assert!(d(-3, 0) < d(-5, -1));
        assert!(d(i128::MAX, 0) > d(1, 126));
    }
}
