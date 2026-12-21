//! Empirical results for the supplied inputs only. No training grant.

#[derive(Clone, Copy)]
pub struct Metadata {
    pub version: Option<u32>,
    pub seed: Option<u64>,
    pub cases: Option<usize>,
    pub step: Option<f64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GradientError {
    MissingMetadata,
    SharedStorage,
    Shape,
    InvalidNumber,
}
use GradientError::*;

#[derive(Debug)]
pub struct Gradient {
    pub version: u32,
    pub seed: u64,
    pub cases: usize,
    pub step: f64,
    pub inputs: Vec<Vec<f64>>,
    pub analytic: Vec<f64>,
    pub central: Vec<f64>,
}
fn validate(
    version: u32,
    cases: usize,
    step: f64,
    inputs: &[&Vec<f64>],
    analytic: &[f64],
) -> Result<(), GradientError> {
    if version == 0 || cases == 0 || !step.is_finite() || step <= 0. {
        return Err(MissingMetadata);
    }
    let mut owners = std::collections::BTreeSet::new();
    for v in inputs {
        if !v.is_empty() && !owners.insert(v.as_ptr()) {
            return Err(SharedStorage);
        }
    }
    if analytic.is_empty() || inputs.iter().map(|v| v.len()).sum::<usize>() != analytic.len() {
        return Err(Shape);
    }
    if !(2. * step).is_finite() || !analytic.iter().all(|x| x.is_finite()) {
        return Err(InvalidNumber);
    }
    for &x in inputs.iter().flat_map(|v| v.iter()) {
        if !(x + step).is_finite() || !(x - step).is_finite() || x + step == x || x - step == x {
            return Err(InvalidNumber);
        }
    }
    Ok(())
}

impl Gradient {
    pub fn first_difference(&self, tolerance: f64) -> Result<Option<usize>, GradientError> {
        let inputs = self.inputs.iter().collect::<Vec<_>>();
        validate(self.version, self.cases, self.step, &inputs, &self.analytic)?;
        if self.central.len() != self.analytic.len() {
            return Err(Shape);
        }
        if !tolerance.is_finite() || tolerance < 0. || !self.central.iter().all(|x| x.is_finite()) {
            return Err(InvalidNumber);
        }
        Ok(self
            .central
            .iter()
            .zip(&self.analytic)
            .position(|(a, b)| (a - b).abs() > tolerance))
    }
}

/// Accept only whole, owned buffers. Two views into the same allocation
/// cannot establish that the original arguments have disjoint storage.
pub fn gradient(
    meta: Metadata,
    inputs: &[&Vec<f64>],
    analytic: &[f64],
    loss: impl Fn(&[f64]) -> f64,
) -> Result<Gradient, GradientError> {
    let (Some(version), Some(seed), Some(cases), Some(step)) =
        (meta.version, meta.seed, meta.cases, meta.step)
    else {
        return Err(MissingMetadata);
    };
    validate(version, cases, step, inputs, analytic)?;
    let mut values = inputs
        .iter()
        .flat_map(|v| v.iter().copied())
        .collect::<Vec<_>>();
    let mut central = vec![];
    for i in 0..values.len() {
        let x = values[i];
        values[i] = x + step;
        let plus = loss(&values);
        values[i] = x - step;
        let minus = loss(&values);
        values[i] = x;
        let slope = (plus - minus) / (2. * step);
        if !slope.is_finite() {
            return Err(InvalidNumber);
        }
        central.push(slope);
    }
    Ok(Gradient {
        version,
        seed,
        cases,
        step,
        inputs: inputs.iter().map(|v| v.to_vec()).collect(),
        analytic: analytic.to_vec(),
        central,
    })
}

/// MSE readout derivatives in row-major weight order, then four biases.
pub fn readout_gradient(
    h: &[[f64; 4]],
    y: &[[f64; 4]],
    targets: &[[f64; 4]],
) -> Result<[f64; 20], GradientError> {
    if h.is_empty() || h.len() != y.len() || h.len() != targets.len() {
        return Err(Shape);
    }
    let mut g = [0.; 20];
    for ((x, row), goal) in h.iter().zip(y).zip(targets) {
        for i in 0..4 {
            let residual = row[i] - goal[i];
            for j in 0..4 {
                g[i * 4 + j] += residual * x[j]
            }
            g[16 + i] += residual;
        }
    }
    for v in &mut g {
        *v = 2. * *v / (4. * h.len() as f64);
        if !v.is_finite() {
            return Err(InvalidNumber);
        }
    }
    Ok(g)
}
