use super::{
    Element::{self, *},
    Error::{self, *},
    Number::{self, *},
    Result,
};
use num_bigint::BigUint;
use std::hint::black_box;

pub fn arithmetic() -> Result<()> {
    let a = black_box(1.0 + f32::EPSILON);
    let b = black_box(1.0 - f32::EPSILON);
    let half = black_box(f32::EPSILON / 2.);
    if (1. + half).to_bits() != 0x3f800000
        || (a + half).to_bits() != 0x3f800002
        || (black_box(f32::from_bits(1)) * 8388608.).to_bits() != 0x00800000
        || (black_box(f32::MIN_POSITIVE) * 0.5).to_bits() != 0x00400000
        || (a * b - 1.).to_bits() != 0
        || (black_box(a * b) - 1.).to_bits() != 0
    {
        return Err(WrongArithmetic);
    }
    let a = black_box(1.0 + f64::EPSILON);
    let b = black_box(1.0 - f64::EPSILON);
    let half = black_box(f64::EPSILON / 2.);
    if (1. + half).to_bits() != 0x3ff0000000000000
        || (a + half).to_bits() != 0x3ff0000000000002
        || (black_box(f64::from_bits(1)) * 4503599627370496.).to_bits() != 1 << 52
        || (black_box(f64::MIN_POSITIVE) * 0.5).to_bits() != 1 << 51
        || (a * b - 1.).to_bits() != 0
        || (black_box(a * b) - 1.).to_bits() != 0
    {
        return Err(WrongArithmetic);
    }
    Ok(())
}

// Round a positive rational, carrying across the normal and overflow boundaries.
fn round(n: &BigUint, d: &BigUint) -> u64 {
    let mut e = n.bits() as i32 - d.bits() as i32;
    if (n << (-e).max(0) as usize) < (d << e.max(0) as usize) {
        e -= 1
    }
    if e > 1023 {
        return f64::INFINITY.to_bits();
    }
    let shift = e.max(-1022) - 52;
    let num = n << (-shift).max(0) as usize;
    let den = d << shift.max(0) as usize;
    let mut q = u64::try_from(&num / &den).unwrap();
    let twice = (num % &den) << 1usize;
    if twice > den || (twice == den && q & 1 == 1) {
        q += 1
    }
    (((shift + 1074) as u64) << 52) + q
}

/// Enclose exp(|x|/1024) in fixed point, then square ten times.
/// For nonzero dyadic x, exp(x) cannot equal a dyadic rounding midpoint.
pub fn exp(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if x == 0. {
        return 1.;
    }
    if x < -746. {
        return 0.;
    }
    if x > 710. {
        return f64::INFINITY;
    }
    let x_sign = x < 0.;
    let x = mf_types::Dyadic::from_f64(x.abs()).unwrap();
    let a = BigUint::from(x.mantissa() as u128);
    let b = BigUint::from(1u8) << (10 - x.exponent()) as usize;
    let mut bits = 128usize; // choice of initial precision
    loop {
        let unit = BigUint::from(1u8) << bits;
        let (mut lo, mut hi) = (unit.clone(), unit.clone());
        let (mut l, mut h) = (unit.clone(), unit.clone());
        for j in 1u64.. {
            let den = &b * j;
            l = l * &a / &den;
            h = (h * &a + &den - 1u8) / den;
            lo += &l;
            hi += &h;
            // Later ratios are below 1/2. Tail <= this term.
            if h.bits() <= 2 {
                hi += h;
                break;
            }
        }
        for _ in 0..10 {
            lo = (&lo * &lo) >> bits;
            hi = (&hi * &hi + &unit - 1u8) >> bits;
        }
        let word = |v: &BigUint| {
            if x_sign {
                round(&unit, v)
            } else {
                round(v, &unit)
            }
        };
        let y = word(&lo);
        if y == word(&hi) {
            return f64::from_bits(y);
        }
        bits *= 2;
    }
}

pub(super) fn supported(e: Element, name: &str) -> Result<()> {
    match e {
        F8e4m3 | F8e5m2 => Err(Unsupported(name.into())),
        Unspecified => Err(ShapeMismatch),
        _ => Ok(()),
    }
}
pub(super) fn floating(e: Element) -> bool {
    matches!(e, F16 | Bf16 | F32 | F64)
}
/// The smallest and the largest integer of the type.
pub(super) fn range(e: Element) -> Option<[i128; 2]> {
    match e {
        Bool => Some([0, 1]),
        U8 | U16 | U32 | U64 => Some([0, (1i128 << (8 * e.width())) - 1]),
        I8 | I16 | I32 | I64 => {
            let top = 1i128 << (8 * e.width() - 1);
            Some([-top, top - 1])
        }
        _ => None,
    }
}
fn fits(i: i128, e: Element) -> bool {
    range(e).is_some_and(|[lo, hi]| (lo..=hi).contains(&i))
}
impl Number {
    pub(super) fn check(self, e: Element) -> Result<()> {
        match self {
            Float(_) if floating(e) => Ok(()),
            Int(i) if fits(i, e) => Ok(()),
            Int(_) if !floating(e) => Err(IntegerOverflow),
            _ => Err(ShapeMismatch),
        }
    }
    pub(super) fn truth(self) -> bool {
        match self {
            Float(x) => x != 0.,
            Int(i) => i != 0,
        }
    }
    pub(super) fn convert(self, e: Element) -> Result<Self> {
        if floating(e) {
            let x = match self {
                Int(i) => i as f64,
                Float(x) => x,
            };
            let y = match e {
                F64 => x,
                F32 => (x as f32) as f64,
                F16 => narrow(x, 10, 15),
                _ => narrow(x, 7, 127),
            };
            if let Int(i) = self
                && y as i128 != i
            {
                return Err(NotExact);
            }
            Ok(Float(y))
        } else {
            let i = match self {
                Int(i) => i,
                Float(x) if x.is_finite() && x.trunc() == x => x as i128,
                _ => return Err(NotExact),
            };
            if fits(i, e) {
                Ok(Int(i))
            } else {
                Err(NotExact)
            }
        }
    }
}
fn pow2(e: i32) -> f64 {
    f64::from_bits(((e + 1023) as u64) << 52)
}
fn narrow(x: f64, fraction: i32, bias: i32) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let e = ((x.abs().to_bits() >> 52) as i32) - 1023;
    let spacing = pow2(e.clamp(1 - bias, bias) - fraction);
    let y = (x / spacing).round_ties_even() * spacing;
    if y.abs() >= pow2(bias + 1) {
        f64::INFINITY.copysign(y)
    } else {
        y
    }
}
pub(super) fn literal(e: Element, w: u32) -> Result<Number> {
    if (w as u64) >> (8 * e.width()).min(32) != 0 || e == Bool && w > 1 {
        return Err(SettingInvalid);
    }
    supported(e, "const")?;
    Ok(match e {
        F64 | I64 | U64 => return Err(Error::Unsupported("const".into())),
        F32 => Float(f32::from_bits(w) as f64),
        Bf16 => Float(f32::from_bits(w << 16) as f64),
        F16 => {
            let f = w & 1023;
            let sign = if w & 32768 != 0 { -1. } else { 1. };
            Float(
                sign * match (w >> 10) & 31 {
                    0 => f as f64 * pow2(-24),
                    31 if f == 0 => f64::INFINITY,
                    31 => f64::NAN,
                    n => (1024 + f) as f64 * pow2(n as i32 - 25),
                },
            )
        }
        I8 => Int(w as i8 as i128),
        I16 => Int(w as i16 as i128),
        I32 => Int(w as i32 as i128),
        _ => Int(i128::from(w)),
    })
}
