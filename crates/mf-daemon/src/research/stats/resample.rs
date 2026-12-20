use super::{Random, Value, finite, require};

#[derive(Debug, Clone, Copy)]
pub struct Resampling {
    pub seed: u64,
    pub draws: usize,
    pub confidence: f64,
}

/// A pointwise percentile interval. Undefined draws (constant ranks) are
/// excluded from both quantiles and reported through the valid count.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interval {
    pub estimate: f64,
    pub low: f64,
    pub high: f64,
    pub blocks: usize,
    pub valid: usize,
    pub draws: usize,
    pub confidence: f64,
}

fn blocks(rows: &[(Value, Value)]) -> Result<Vec<(f64, f64)>, &'static str> {
    if rows.len() < 2 {
        return Err(
            "An interval or rank needs at least two independent blocks. Collect another run.",
        );
    }
    let (a, b) = rows[0];
    rows.iter()
        .map(|&(x, y)| Ok((require(x, a.unit)?, require(y, b.unit)?)))
        .collect()
}

fn interval(
    estimate: f64,
    mut draws: Vec<f64>,
    n: usize,
    plan: Resampling,
) -> Result<Interval, &'static str> {
    if draws.is_empty() {
        return Err("No defined draws. Check rank variation and resampling plan.");
    }
    draws.sort_by(f64::total_cmp);
    let quantile = |p: f64| {
        let i = p * (draws.len() - 1) as f64;
        let t = i.fract();
        draws[i.floor() as usize] * (1. - t) + draws[i.ceil() as usize] * t
    };
    let tail = (1. - plan.confidence) * 0.5;
    Ok(Interval {
        estimate,
        low: finite(quantile(tail))?,
        high: finite(quantile(1. - tail))?,
        blocks: n,
        valid: draws.len(),
        draws: plan.draws,
        confidence: plan.confidence,
    })
}

fn resample<T: Copy>(
    values: &[T],
    plan: Resampling,
    mut visit: impl FnMut(&[T]) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    if plan.draws == 0 || !(0. < plan.confidence && plan.confidence < 1.) {
        return Err(
            "Invalid resampling plan. Use positive draws and confidence between zero and one.",
        );
    }
    let mut rng = Random(plan.seed);
    let mut sample = Vec::with_capacity(values.len());
    for _ in 0..plan.draws {
        sample.clear();
        for _ in values {
            sample.push(values[rng.below(values.len())]);
        }
        visit(&sample)?;
    }
    Ok(())
}

/// A minus B in the common loss unit, preserving each matched pair.
pub fn paired(rows: &[(Value, Value)], plan: Resampling) -> Result<Interval, &'static str> {
    let pairs = blocks(rows)?;
    require(rows[0].1, rows[0].0.unit)?;
    let mean = |sample: &[(f64, f64)]| {
        let mut sum = super::exact::Sum::new();
        for &(x, y) in sample {
            sum.add(x, 1);
            sum.add(-y, 1);
        }
        sum.mean(sample.len() as u64)
    };
    let estimate = mean(&pairs)?;
    let mut draws = Vec::new();
    resample(&pairs, plan, |sample| {
        draws.push(mean(sample)?);
        Ok(())
    })?;
    interval(estimate, draws, pairs.len(), plan)
}

fn centered_ranks(rows: &[(f64, f64)], column: fn(&(f64, f64)) -> f64) -> Vec<f64> {
    let n = rows.len();
    let mut order: Vec<_> = (0..n).collect();
    order.sort_by(|&i, &j| {
        column(&rows[i])
            .partial_cmp(&column(&rows[j]))
            .expect("finite values")
    });
    let mut result = vec![0.; n];
    let mut i = 0;
    while i < n {
        let mut j = i + 1;
        while j < n && column(&rows[order[i]]) == column(&rows[order[j]]) {
            j += 1;
        }
        for &index in &order[i..j] {
            result[index] = (i as f64 + j as f64 - n as f64) / 2.;
        }
        i = j;
    }
    result
}

fn correlations(rows: &[(f64, f64)]) -> Option<(f64, f64)> {
    let x = centered_ranks(rows, |r| r.0);
    let y = centered_ranks(rows, |r| r.1);
    let (mut xx, mut yy, mut xy) = (0., 0., 0.);
    let (mut nx, mut ny, mut concordance) = (0_f64, 0_f64, 0_f64);
    for i in 0..rows.len() {
        xx += x[i] * x[i];
        yy += y[i] * y[i];
        xy += x[i] * y[i];
        for j in 0..i {
            let dx = x[i].total_cmp(&x[j]) as i8 as f64;
            let dy = y[i].total_cmp(&y[j]) as i8 as f64;
            nx += dx.abs();
            ny += dy.abs();
            concordance += dx * dy;
        }
    }
    if xx == 0. || yy == 0. {
        return None;
    }
    Some((xy / (xx * yy).sqrt(), concordance / (nx * ny).sqrt()))
}

/// Spearman rho (average ranks) and Kendall tau-b. Each series has its own
/// unit. A constant series has no rank correlation.
pub fn ranks(rows: &[(Value, Value)]) -> Result<(f64, f64), &'static str> {
    correlations(&blocks(rows)?).ok_or("Constant ranks. Supply two varying series.")
}

pub fn rank_intervals(
    rows: &[(Value, Value)],
    plan: Resampling,
) -> Result<(Interval, Interval), &'static str> {
    let (rho, tau) = ranks(rows)?;
    let pairs = blocks(rows)?;
    let (mut r, mut t) = (vec![], vec![]);
    resample(&pairs, plan, |sample| {
        if let Some((a, b)) = correlations(sample) {
            r.push(a);
            t.push(b);
        }
        Ok(())
    })?;
    Ok((
        interval(rho, r, rows.len(), plan)?,
        interval(tau, t, rows.len(), plan)?,
    ))
}
