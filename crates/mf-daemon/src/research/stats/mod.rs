//! Pure statistical calculations. Each row in a resampling input is one
//! independent matched block, with dependent observations already grouped.
mod exact;
pub use exact::{HolmRow, Probability, Tail, binomial, holm};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Bits,
    Nats,
    BitsPerByte,
    NatsPerToken,
    Seconds,
    Count,
    Other(u64),
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Value {
    pub amount: f64,
    pub unit: Unit,
}

fn finite(x: f64) -> Result<f64, &'static str> {
    if x.is_finite() {
        Ok(x)
    } else {
        Err("Nonfinite measurement or result. Check inputs and scale.")
    }
}

fn require(value: Value, unit: Unit) -> Result<f64, &'static str> {
    if value.unit != unit {
        return Err("Mixed units. Convert to one common unit first.");
    }
    finite(value.amount)
}

pub fn percentage(counts: Option<(u64, u64)>) -> Result<f64, &'static str> {
    let (part, total) = counts.ok_or("Missing counts. Supply both the numerator and total.")?;
    if total == 0 || part > total {
        return Err("Invalid counts. Use a positive total at least as large as the numerator.");
    }
    Ok(100. * (part as f64 / total as f64))
}

fn aggregate(rows: &[(Value, u64)], weighted: bool) -> Result<(Value, u64), &'static str> {
    let unit = rows
        .first()
        .ok_or("No observations. Supply values with counts.")?
        .0
        .unit;
    let mut count = 0u64;
    let mut sum = 0.;
    for &(value, n) in rows {
        if n == 0 {
            return Err("Missing denominator. Supply positive counts.");
        }
        count = count
            .checked_add(n)
            .ok_or("Count overflow. Check the denominators.")?;
        let x = require(value, unit)?;
        if !weighted && x < 0. {
            return Err("Negative information. Supply nonnegative log losses.");
        }
        sum += if weighted { x * n as f64 } else { x };
    }
    Ok((
        Value {
            amount: finite(sum / count as f64)?,
            unit,
        },
        count,
    ))
}

pub fn pooled_mean(rows: &[(Value, u64)]) -> Result<(Value, u64), &'static str> {
    aggregate(rows, true)
}

/// Rows contain total information (bits or nats) and byte count on the same sample.
pub fn bits_per_byte(rows: &[(Value, u64)]) -> Result<f64, &'static str> {
    let (value, _) = aggregate(rows, false)?;
    match value.unit {
        Unit::Bits => Ok(value.amount),
        Unit::Nats => finite(value.amount / std::f64::consts::LN_2),
        _ => Err("Expected total information. Supply bits or nats and the byte count."),
    }
}

mod resample;
pub use resample::{Interval, Resampling, paired, rank_intervals, ranks};

/// SplitMix64 with rejection of the incomplete prefix for bounded integers.
pub(super) struct Random(pub(super) u64);
impl Random {
    pub(super) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    pub(super) fn below(&mut self, n: usize) -> usize {
        let n = n as u64;
        loop {
            let x = self.next();
            if x >= n.wrapping_neg() % n {
                return (x % n) as usize;
            }
        }
    }
}

#[cfg(test)]
mod tests;

mod sequential;
pub use sequential::{Block, Decision, Direction, Plan, Sequential, sequential_test};

#[cfg(test)]
mod nulls;
